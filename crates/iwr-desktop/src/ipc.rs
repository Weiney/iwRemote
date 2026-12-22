use std::collections::HashMap;
use std::fs::{self, File};
use std::io::Write;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock, Weak};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use iwr_host::clipboard::ClipboardManager;
use iwr_host::files::resolve_existing_sandboxed_path;
use iwr_host::{
    HostConfigPatch, HostRuntime, HostRuntimeEvent, HostServerConfig, PasswordSnapshot,
    VdHostDiagnostics,
};
use iwr_lan::{BeaconIdentity, LanDiscoveryHandle, LanDiscoveryOptions, LanDiscoveryService};
use iwr_protocol::{
    decode_base64, encode_base64, normalize_fingerprint, sanitize_file_name, truncate_utf8_bytes,
    ConnectLinkData, HelloClientInfo, IdentityKeypair, Platform, PrivacyCurtainPolicy, SessionMode,
    VirtualDisplayPreset, CLIPBOARD_IMAGE_MAX_BYTES,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::{broadcast, watch};
use url::Url;

use crate::local_auth::LocalAuthManager;
use crate::store::{AddressBookEntry, DesktopStore, RecentEntry, Settings, SettingsPatch};

#[cfg(any(target_os = "macos", test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
struct MacosPermsProbeOutput {
    screen: bool,
    accessibility: bool,
}

#[cfg(any(target_os = "macos", test))]
fn parse_macos_perms_probe_output(stdout: &[u8]) -> Option<(bool, bool)> {
    let parsed: MacosPermsProbeOutput = serde_json::from_slice(stdout).ok()?;
    Some((parsed.screen, parsed.accessibility))
}

#[cfg(any(target_os = "macos", test))]
const fn missing_macos_tcc_service(
    kind: crate::macos_perm_helper::MacosPermKind,
    live_screen: bool,
    live_ax: bool,
) -> Option<&'static str> {
    match kind {
        crate::macos_perm_helper::MacosPermKind::Screen => {
            if live_screen {
                None
            } else {
                Some("ScreenCapture")
            }
        }
        crate::macos_perm_helper::MacosPermKind::Accessibility => {
            if live_ax {
                None
            } else {
                Some("Accessibility")
            }
        }
    }
}

#[cfg(target_os = "macos")]
static MACOS_PERMS_PROBE_CACHE: Mutex<Option<(std::time::Instant, (bool, bool))>> =
    Mutex::new(None);

#[cfg(target_os = "macos")]
fn run_macos_perms_subprocess_probe(exe: &Path) -> Option<(bool, bool)> {
    use std::process::{Command, Stdio};

    let output = Command::new(exe)
        .arg("--check-macos-perms")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    parse_macos_perms_probe_output(&output.stdout)
}

#[cfg(target_os = "macos")]
fn probe_macos_permissions_with_ttl(ttl: Duration) -> (bool, bool) {
    if !ttl.is_zero() {
        let guard = MACOS_PERMS_PROBE_CACHE
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some((fetched_at, cached)) = *guard {
            if fetched_at.elapsed() < ttl {
                return cached;
            }
        }
    }

    let fresh = std::env::current_exe()
        .ok()
        .and_then(|exe| run_macos_perms_subprocess_probe(&exe))
        .unwrap_or_else(|| {
            (
                iwr_host::macos_screen_capture_permitted(),
                iwr_host::macos_accessibility_permitted(),
            )
        });

    let mut guard = MACOS_PERMS_PROBE_CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    *guard = Some((std::time::Instant::now(), fresh));
    fresh
}

#[cfg(target_os = "macos")]
fn probe_macos_permissions_live() -> (bool, bool) {
    probe_macos_permissions_with_ttl(Duration::from_millis(750))
}

#[cfg(target_os = "macos")]
fn probe_macos_permissions_fresh() -> (bool, bool) {
    probe_macos_permissions_with_ttl(Duration::ZERO)
}

#[cfg(target_os = "macos")]
fn reset_macos_tcc_service(service: &str) {
    use std::process::{Command, Stdio};

    let _ = Command::new("/usr/bin/tccutil")
        .args(["reset", service, "com.iwremote.desktop"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let mut cache = MACOS_PERMS_PROBE_CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    *cache = None;
}

static DOWNLOAD_PART_SEQ: AtomicU64 = AtomicU64::new(1);

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn escape_js_json(json: String) -> String {
    if json.contains('\u{2028}') || json.contains('\u{2029}') {
        json.replace('\u{2028}', "\\u2028")
            .replace('\u{2029}', "\\u2029")
    } else {
        json
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostListenStatus {
    pub listening: bool,
    pub port: u16,
    pub addrs: Vec<String>,
    pub fingerprint: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LanPeerDto {
    pub fingerprint: String,
    pub name: String,
    pub platform: Platform,
    pub port: u16,
    pub addrs: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mac: Option<String>,
    pub last_seen: u64,
}

impl From<iwr_lan::LanPeer> for LanPeerDto {
    fn from(p: iwr_lan::LanPeer) -> Self {
        Self {
            fingerprint: p.fingerprint,
            name: p.name,
            platform: p.platform,
            port: p.port,
            addrs: p.addrs,
            mac: p.mac,
            last_seen: p.last_seen_ms,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IncomingRequestDto {
    pub session_id: String,
    pub from: HelloClientInfo,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_addr: Option<String>,
    pub mode: SessionMode,
    pub expires_at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ViewerParams {
    pub session_id: String,
    pub addr: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alt_addrs: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_fingerprint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_platform: Option<Platform>,
    pub mode: SessionMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remember_password: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub virtual_display: Option<VirtualDisplayPreset>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub privacy: Option<bool>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct IpcRequest {
    pub id: u64,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IpcResponse {
    #[serde(rename = "type")]
    pub msg_type: &'static str,
    pub id: u64,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl IpcResponse {
    fn success(id: u64, value: Value) -> Self {
        Self {
            msg_type: "response",
            id,
            ok: true,
            result: Some(value),
            error: None,
        }
    }

    fn failure(id: u64, err: impl Into<String>) -> Self {
        Self {
            msg_type: "response",
            id,
            ok: false,
            result: None,
            error: Some(err.into()),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IpcEventEnvelope {
    #[serde(rename = "type")]
    pub msg_type: &'static str,
    pub event: String,
    pub payload: Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditMenuAction {
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    SelectAll,
}

impl EditMenuAction {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "undo" => Some(Self::Undo),
            "redo" => Some(Self::Redo),
            "cut" => Some(Self::Cut),
            "copy" => Some(Self::Copy),
            "paste" => Some(Self::Paste),
            "selectAll" => Some(Self::SelectAll),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DesktopUiCmd {
    MinimizeWindow {
        webview_id: String,
    },
    ToggleMaximizeWindow {
        webview_id: String,
    },
    CloseWindow {
        webview_id: String,
    },
    DragWindow {
        webview_id: String,
    },
    SetFullscreen {
        webview_id: String,
        fullscreen: bool,
    },
    UpdateViewerShortcutGrab {
        webview_id: String,
        enabled: Option<bool>,
        capture_eligible: Option<bool>,
        paused_by_escape: Option<bool>,
    },
    ViewerNativeKeyBatch {
        webview_id: String,
        events: Vec<crate::shortcut_grab::NativeKeyPayload>,
    },
    ShortcutGrabEscapeToggled {
        webview_id: String,
    },
    ShortcutGrabTapTimeout {
        webview_id: Option<String>,
    },
    OpenViewerWindow {
        session_id: String,
    },
    OpenApprovalWindow {
        session_id: String,
    },
    CloseApprovalWindow {
        session_id: String,
    },
    SyncActiveSessions {
        count: usize,
    },
    ToggleTrayPopover {
        anchor_x: i32,
        anchor_y: i32,
    },
    OpenMainWindow,
    HideToTray {
        webview_id: String,
    },
    SetControlBarExpanded {
        expanded: bool,
    },
    ActivateExistingInstance {
        raw_link: Option<String>,
    },
    SyncTheme {
        is_dark: bool,
    },
    ShowMacosPermHelper {
        kind: crate::macos_perm_helper::MacosPermKind,
        chained: bool,
    },
    SyncMacosPermHelper,
    CloseMacosPermHelper,
    QuitApp,
    PerformEditAction(EditMenuAction),
    BroadcastEvent {
        json: String,
    },
    DeliverReply {
        webview_id: String,
        json: String,
    },
}

pub type EventCallback = Arc<dyn Fn(IpcEventEnvelope) + Send + Sync>;
pub type UiCommandCallback = Arc<dyn Fn(DesktopUiCmd) + Send + Sync>;

#[derive(Clone)]
pub struct IpcRouterConfig {
    pub data_dir: PathBuf,
    pub port_override: Option<u16>,
    pub lan_bind_port: u16,
    pub download_dir: PathBuf,
    pub initial_deep_link: Option<ConnectLinkData>,
    pub auto_accept: bool,
    pub fake_vdd: bool,
    pub fake_windows: bool,
    pub fake_capture: bool,
    pub fake_input_log: Option<PathBuf>,
    pub fake_clipboard: bool,
    pub manage_os_autostart: bool,
}

#[derive(Clone)]
struct HostFlags {
    auto_accept: bool,
    fake_vdd: bool,
    fake_windows: bool,
    fake_capture: bool,
    fake_input_log: Option<PathBuf>,
    download_dir: PathBuf,
    diag_log_path: PathBuf,
}

struct ActiveDownloadFile {
    safe_name: String,
    temp_path: PathBuf,
    file: File,
}

#[derive(Debug, Clone)]
struct OutboundViewerRecord {
    target_fingerprint: String,
    mode: SessionMode,
}

pub struct IpcRouter {
    store: DesktopStore,
    local_auth: Arc<LocalAuthManager>,
    identity: IdentityKeypair,
    fingerprint: String,
    host_flags: HostFlags,
    reconfig_lock: Mutex<()>,
    host: RwLock<Option<Arc<HostRuntime>>>,
    host_gen: AtomicU64,
    listen_status: RwLock<HostListenStatus>,
    lan: LanDiscoveryHandle,
    clipboard: Arc<ClipboardManager>,
    fake_clipboard: bool,
    manage_os_autostart: bool,
    pending_approvals: Mutex<HashMap<String, IncomingRequestDto>>,
    pending_viewers: Mutex<HashMap<String, ViewerParams>>,
    active_outbound_viewers: Mutex<HashMap<String, OutboundViewerRecord>>,
    initial_deep_link: Mutex<Option<ConnectLinkData>>,
    active_downloads: Mutex<HashMap<(String, String), ActiveDownloadFile>>,
    download_finalize_lock: Mutex<()>,
    update_install_lock: Mutex<()>,
    on_event: Option<EventCallback>,
    on_ui_cmd: Option<UiCommandCallback>,
    rt_handle: tokio::runtime::Handle,
    _owned_rt: Option<tokio::runtime::Runtime>,
    shutdown_once: AtomicBool,
    shutdown_tx: watch::Sender<bool>,
    privacy_curtain_active: AtomicBool,
    last_connected_sessions: AtomicUsize,
    perm_flow_gen: AtomicU64,
    #[cfg(target_os = "macos")]
    last_auto_perm_helper_ms: AtomicU64,
}

impl IpcRouter {
    pub fn start(
        config: IpcRouterConfig,
        on_event: Option<EventCallback>,
        on_ui_cmd: Option<UiCommandCallback>,
    ) -> Result<Arc<Self>, String> {
        let (rt_handle, owned_rt) = match tokio::runtime::Handle::try_current() {
            Ok(h) => (h, None),
            Err(_) => {
                let rt = tokio::runtime::Builder::new_multi_thread()
                    .enable_all()
                    .build()
                    .map_err(|e| format!("failed to build tokio runtime: {e}"))?;
                let h = rt.handle().clone();
                (h, Some(rt))
            }
        };

        let _enter = rt_handle.enter();

        let store = DesktopStore::open(&config.data_dir).map_err(|e| {
            format!(
                "failed to open desktop store at {}: {e}",
                config.data_dir.display()
            )
        })?;
        let identity = store.identity_keypair();
        let fingerprint = identity.fingerprint();
        let settings = store.get_settings();
        let perm_pw = store.permanent_password();

        let target_port = config.port_override.unwrap_or(settings.listen_port);
        let host_flags = HostFlags {
            auto_accept: config.auto_accept,
            fake_vdd: config.fake_vdd,
            fake_windows: config.fake_windows,
            fake_capture: config.fake_capture,
            fake_input_log: config.fake_input_log.clone(),
            download_dir: config.download_dir.clone(),
            diag_log_path: config.data_dir.join("logs").join("host-diagnostics.log"),
        };

        let (initial_host, initial_status) = start_host_instance(
            &identity,
            &fingerprint,
            &settings,
            perm_pw.as_deref(),
            target_port,
            &host_flags,
        );

        let initial_beacon = build_beacon_if_active(
            &fingerprint,
            &settings,
            &initial_status,
            host_flags.fake_capture,
        );
        let mut lan_opts = LanDiscoveryOptions::default();
        if config.lan_bind_port == 0 {
            lan_opts.bind_addr = SocketAddr::from(([127, 0, 0, 1], 0));
            lan_opts.multicast_v4 = None;
            lan_opts.broadcast_targets = Vec::new();
        } else {
            lan_opts.bind_addr = SocketAddr::from(([0, 0, 0, 0], config.lan_bind_port));
        }
        lan_opts.local_fingerprint = Some(fingerprint.clone());
        lan_opts.beacon = initial_beacon;

        let lan = LanDiscoveryService::start(lan_opts)
            .map_err(|e| format!("failed to start LAN discovery service: {e}"))?;
        sync_lan_scan_context_to_handle(&lan, &store);

        let clipboard = Arc::new(ClipboardManager::new(config.fake_clipboard));
        let (shutdown_tx, shutdown_rx) = watch::channel(false);

        let router = Arc::new(Self {
            store,
            local_auth: Arc::new(LocalAuthManager::new()),
            identity,
            fingerprint,
            host_flags,
            reconfig_lock: Mutex::new(()),
            host: RwLock::new(initial_host.clone()),
            host_gen: AtomicU64::new(1),
            listen_status: RwLock::new(initial_status),
            lan: lan.clone(),
            clipboard,
            fake_clipboard: config.fake_clipboard,
            manage_os_autostart: config.manage_os_autostart,
            pending_approvals: Mutex::new(HashMap::new()),
            pending_viewers: Mutex::new(HashMap::new()),
            active_outbound_viewers: Mutex::new(HashMap::new()),
            initial_deep_link: Mutex::new(config.initial_deep_link),
            active_downloads: Mutex::new(HashMap::new()),
            download_finalize_lock: Mutex::new(()),
            update_install_lock: Mutex::new(()),
            on_event,
            on_ui_cmd,
            rt_handle: rt_handle.clone(),
            _owned_rt: owned_rt,
            shutdown_once: AtomicBool::new(false),
            shutdown_tx,
            privacy_curtain_active: AtomicBool::new(false),
            last_connected_sessions: AtomicUsize::new(0),
            perm_flow_gen: AtomicU64::new(0),
            #[cfg(target_os = "macos")]
            last_auto_perm_helper_ms: AtomicU64::new(0),
        });

        if let Some(ref host) = initial_host {
            router.spawn_host_listener(host.subscribe_events(), 1);
        }
        router.spawn_lan_listener(lan.subscribe(), shutdown_rx.clone());
        router.spawn_clipboard_watcher(shutdown_rx);

        Ok(router)
    }

    fn spawn_host_listener(
        self: &Arc<Self>,
        mut rx: broadcast::Receiver<HostRuntimeEvent>,
        generation: u64,
    ) {
        let weak: Weak<Self> = Arc::downgrade(self);
        let mut shutdown_rx = self.shutdown_tx.subscribe();
        self.rt_handle.spawn(async move {
            loop {
                tokio::select! {
                    changed = shutdown_rx.changed() => {
                        if changed.is_err() || *shutdown_rx.borrow() {
                            break;
                        }
                    }
                    msg = rx.recv() => {
                        match msg {
                            Ok(ev) => {
                                let Some(router) = weak.upgrade() else { break };
                                if router.host_gen.load(Ordering::Acquire) != generation {
                                    break;
                                }
                                router.on_host_runtime_event(ev);
                            }
                            Err(broadcast::error::RecvError::Lagged(_)) => continue,
                            Err(broadcast::error::RecvError::Closed) => break,
                        }
                    }
                }
            }
        });
    }

    fn spawn_lan_listener(
        self: &Arc<Self>,
        mut rx: broadcast::Receiver<Vec<iwr_lan::LanPeer>>,
        mut shutdown_rx: watch::Receiver<bool>,
    ) {
        let weak: Weak<Self> = Arc::downgrade(self);
        self.rt_handle.spawn(async move {
            loop {
                tokio::select! {
                    changed = shutdown_rx.changed() => {
                        if changed.is_err() || *shutdown_rx.borrow() {
                            break;
                        }
                    }
                    msg = rx.recv() => {
                        match msg {
                            Ok(peers) => {
                                let Some(router) = weak.upgrade() else { break };
                                router.sync_discovered_peer_macs(&peers);
                                let dtos: Vec<LanPeerDto> = peers.into_iter().map(LanPeerDto::from).collect();
                                if let Ok(val) = serde_json::to_value(dtos) {
                                    router.emit_event("lan:peers", val);
                                }
                            }
                            Err(broadcast::error::RecvError::Lagged(_)) => continue,
                            Err(broadcast::error::RecvError::Closed) => break,
                        }
                    }
                }
            }
        });
    }

    fn spawn_clipboard_watcher(self: &Arc<Self>, mut shutdown_rx: watch::Receiver<bool>) {
        let weak: Weak<Self> = Arc::downgrade(self);
        let use_win32_seq = cfg!(target_os = "windows")
            && !self.fake_clipboard
            && !std::env::var("IWR_FAKE_CLIPBOARD")
                .map(|v| matches!(v.trim(), "1" | "true" | "TRUE"))
                .unwrap_or(false);
        self.rt_handle.spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_millis(850));
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            tick.tick().await;
            #[cfg(target_os = "windows")]
            let mut last_seq: u32 = if use_win32_seq {
                unsafe {
                    windows_sys::Win32::System::DataExchange::GetClipboardSequenceNumber()
                }
            } else {
                0
            };
            #[cfg(not(target_os = "windows"))]
            let _ = use_win32_seq;
            loop {
                tokio::select! {
                    changed = shutdown_rx.changed() => {
                        if changed.is_err() || *shutdown_rx.borrow() {
                            break;
                        }
                    }
                    _ = tick.tick() => {
                        #[cfg(target_os = "windows")]
                        let observed_seq: u32 = if use_win32_seq {
                            let seq = unsafe {
                                windows_sys::Win32::System::DataExchange::GetClipboardSequenceNumber()
                            };
                            if seq == last_seq {
                                continue;
                            }
                            seq
                        } else {
                            0
                        };
                        let Some(router) = weak.upgrade() else { break };
                        let clip = router.clipboard.clone();
                        drop(router);
                        let Ok((maybe_text, read_ok)) =
                            tokio::task::spawn_blocking(move || clip.poll_host_change_status())
                                .await
                        else {
                            continue;
                        };
                        #[cfg(target_os = "windows")]
                        if use_win32_seq && read_ok {
                            let seq_after = unsafe {
                                windows_sys::Win32::System::DataExchange::GetClipboardSequenceNumber()
                            };
                            if seq_after == observed_seq {
                                last_seq = observed_seq;
                            }
                        }
                        #[cfg(not(target_os = "windows"))]
                        let _ = read_ok;
                        let Some(text) = maybe_text else {
                            continue;
                        };
                        let Some(router) = weak.upgrade() else { break };
                        if !router.shutdown_once.load(Ordering::Acquire) {
                            router.emit_event("clipboard:changed", Value::String(text));
                        }
                    }
                }
            }
        });
    }

    fn emit_control_bar_sync(&self, connected_count: usize) {
        let curtain_active = if let Some(host) = self.current_host() {
            let active = host.virtual_display_status().privacy_curtain;
            self.privacy_curtain_active.store(active, Ordering::Release);
            active
        } else {
            self.privacy_curtain_active.load(Ordering::Acquire)
        };
        let visible_count = if curtain_active { 0 } else { connected_count };
        self.emit_ui_cmd(DesktopUiCmd::SyncActiveSessions {
            count: visible_count,
        });
    }

    fn sync_session_windows(&self, sessions: &[iwr_host::ActiveHostSession]) {
        let connected_count = sessions.iter().filter(|s| s.state == "connected").count();
        self.last_connected_sessions
            .store(connected_count, Ordering::Release);
        let stale_approvals: Vec<String> = {
            let now = now_epoch_ms();
            let mut guard = self
                .pending_approvals
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let mut to_close = Vec::new();
            guard.retain(|sid, req| {
                let still_awaiting = req.expires_at > now
                    && sessions
                        .iter()
                        .any(|s| s.session_id == *sid && s.state == "awaiting-approval");
                if !still_awaiting {
                    to_close.push(sid.clone());
                }
                still_awaiting
            });
            to_close
        };
        for session_id in stale_approvals {
            self.emit_ui_cmd(DesktopUiCmd::CloseApprovalWindow { session_id });
        }
        self.emit_control_bar_sync(connected_count);
    }

    fn on_host_runtime_event(self: &Arc<Self>, ev: HostRuntimeEvent) {
        match ev {
            HostRuntimeEvent::SessionsChanged { sessions } => {
                if let Ok(val) = serde_json::to_value(&sessions) {
                    self.emit_event("host:sessions", val);
                }
                self.sync_session_windows(&sessions);
            }
            HostRuntimeEvent::PasswordsChanged { passwords } => {
                if let Ok(val) = serde_json::to_value(&passwords) {
                    self.emit_event("host:passwords", val);
                }
            }
            HostRuntimeEvent::IncomingApproval {
                session_id,
                client_id,
                client_name,
                client_platform,
                mode,
                remote_addr,
                expires_at,
            } => {
                let dto = IncomingRequestDto {
                    session_id: session_id.clone(),
                    from: HelloClientInfo {
                        id: client_id,
                        name: client_name,
                        platform: client_platform,
                        host_fingerprint: None,
                    },
                    remote_addr: Some(remote_addr),
                    mode,
                    expires_at,
                };
                {
                    let now = now_epoch_ms();
                    let mut guard = self
                        .pending_approvals
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    guard.retain(|_, req| req.expires_at > now);
                    guard.insert(session_id.clone(), dto.clone());
                }
                if let Ok(val) = serde_json::to_value(&dto) {
                    self.emit_event("host:incoming", val);
                }
                self.emit_ui_cmd(DesktopUiCmd::OpenApprovalWindow {
                    session_id: session_id.clone(),
                });

                let weak = Arc::downgrade(self);
                let delay_ms = expires_at
                    .saturating_sub(now_epoch_ms())
                    .saturating_add(250);
                self.rt_handle.spawn(async move {
                    tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                    if let Some(router) = weak.upgrade() {
                        let expired = {
                            let mut guard = router
                                .pending_approvals
                                .lock()
                                .unwrap_or_else(|e| e.into_inner());
                            guard.remove(&session_id).is_some()
                        };
                        if expired {
                            router.emit_ui_cmd(DesktopUiCmd::CloseApprovalWindow { session_id });
                        }
                    }
                });
            }
            HostRuntimeEvent::VirtualDisplayChanged { status } => {
                self.privacy_curtain_active
                    .store(status.privacy_curtain, Ordering::Release);
                if let Ok(val) = serialize_vd_status_with_snug(status) {
                    self.emit_event("host:vd-status", val);
                }
            }
            HostRuntimeEvent::PrivacyCurtainChanged { enabled } => {
                self.privacy_curtain_active.store(enabled, Ordering::Release);
                if let Some(host) = self.current_host() {
                    if let Ok(val) = serialize_vd_status_with_snug(host.virtual_display_status()) {
                        self.emit_event("host:vd-status", val);
                    }
                }
                let connected_count = self
                    .current_host()
                    .map(|h| {
                        h.list_sessions()
                            .iter()
                            .filter(|s| s.state == "connected")
                            .count()
                    })
                    .unwrap_or_else(|| self.last_connected_sessions.load(Ordering::Acquire));
                self.last_connected_sessions
                    .store(connected_count, Ordering::Release);
                self.emit_control_bar_sync(connected_count);
            }
            HostRuntimeEvent::MacosPermissionNeeded {
                screen_missing,
                accessibility_missing,
            } => {
                #[cfg(target_os = "macos")]
                {
                    self.emit_os_permissions_event();
                    if self.on_ui_cmd.is_some() && (screen_missing || accessibility_missing) {
                        let now_ms = now_epoch_ms();
                        let prev = self.last_auto_perm_helper_ms.load(Ordering::Acquire);
                        if (prev == 0 || now_ms.saturating_sub(prev) >= 45_000)
                            && self
                                .last_auto_perm_helper_ms
                                .compare_exchange(prev, now_ms, Ordering::AcqRel, Ordering::Acquire)
                                .is_ok()
                        {
                            let target = if screen_missing {
                                crate::macos_perm_helper::MacosPermKind::Screen
                            } else {
                                crate::macos_perm_helper::MacosPermKind::Accessibility
                            };
                            self.start_macos_perm_flow(target);
                        }
                    }
                }
                #[cfg(not(target_os = "macos"))]
                let _ = (screen_missing, accessibility_missing);
            }
        }
    }

    #[cfg(target_os = "macos")]
    fn emit_os_permissions_event(&self) {
        let (screen_ok, acc_ok) = probe_macos_permissions_live();
        let screen = if screen_ok { "granted" } else { "denied" };
        let accessibility = if acc_ok { "granted" } else { "denied" };
        self.emit_event(
            "host:os-permissions",
            json!({
                "screen": screen,
                "accessibility": accessibility,
            }),
        );
    }

    pub fn cancel_macos_perm_flow(&self) {
        self.perm_flow_gen.fetch_add(1, Ordering::AcqRel);
    }

    pub fn start_macos_perm_flow(
        self: &Arc<Self>,
        initial_kind: crate::macos_perm_helper::MacosPermKind,
    ) {
        #[cfg(not(target_os = "macos"))]
        {
            let _ = initial_kind;
        }
        #[cfg(target_os = "macos")]
        {
            use crate::macos_perm_helper::MacosPermKind;

            let flow_gen = self.perm_flow_gen.fetch_add(1, Ordering::AcqRel) + 1;
            let (live_screen, live_ax) = probe_macos_permissions_fresh();
            if let Some(service) = missing_macos_tcc_service(initial_kind, live_screen, live_ax) {
                reset_macos_tcc_service(service);
            }

            let _ = std::process::Command::new("/usr/bin/open")
                .arg(initial_kind.settings_url())
                .spawn();

            let app_bundle = crate::macos_perm_helper::current_draggable_app_bundle();
            let has_bundle = app_bundle.is_some();
            if has_bundle {
                self.emit_ui_cmd(DesktopUiCmd::ShowMacosPermHelper {
                    kind: initial_kind,
                    chained: false,
                });
            }

            let weak = Arc::downgrade(self);
            let mut shutdown_rx = self.shutdown_tx.subscribe();
            self.rt_handle.spawn(async move {
                let mut current_kind = initial_kind;
                let mut last_screen = live_screen;
                let mut last_ax = live_ax;
                let mut closed_helper = false;
                let mut tick = tokio::time::interval(Duration::from_millis(350));
                tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                tick.tick().await;

                for _ in 0..360 {
                    tokio::select! {
                        changed = shutdown_rx.changed() => {
                            if changed.is_err() || *shutdown_rx.borrow() {
                                break;
                            }
                        }
                        _ = tick.tick() => {
                            let Some(router) = weak.upgrade() else { break };
                            if router.shutdown_once.load(Ordering::Acquire)
                                || router.perm_flow_gen.load(Ordering::Acquire) != flow_gen
                            {
                                break;
                            }

                            if has_bundle {
                                router.emit_ui_cmd(DesktopUiCmd::SyncMacosPermHelper);
                            }

                            let Ok((screen_ok, ax_ok)) =
                                tokio::task::spawn_blocking(probe_macos_permissions_fresh).await
                            else {
                                continue;
                            };
                            let Some(router) = weak.upgrade() else { break };
                            if router.shutdown_once.load(Ordering::Acquire)
                                || router.perm_flow_gen.load(Ordering::Acquire) != flow_gen
                            {
                                break;
                            }

                            if screen_ok && ax_ok {
                                closed_helper = true;
                                router.emit_ui_cmd(DesktopUiCmd::CloseMacosPermHelper);
                                router.emit_os_permissions_event();
                                if !iwr_host::macos_screen_capture_permitted()
                                    && !router.has_active_connected_sessions()
                                {
                                    if let Some(ref bundle_path) = app_bundle {
                                        use std::os::unix::process::CommandExt;
                                        use std::process::{Command, Stdio};

                                        let pid = std::process::id().to_string();
                                        let spawned = Command::new("/bin/sh")
                                            .args([
                                                "-c",
                                                "for _ in 1 2 3 4 5 6 7 8 9 10; do kill -0 \"$2\" 2>/dev/null || break; sleep 0.2; done; /usr/bin/open \"$1\"",
                                                "--",
                                            ])
                                            .arg(bundle_path)
                                            .arg(pid)
                                            .stdin(Stdio::null())
                                            .stdout(Stdio::null())
                                            .stderr(Stdio::null())
                                            .process_group(0)
                                            .spawn()
                                            .is_ok();
                                        if spawned {
                                            router.emit_ui_cmd(DesktopUiCmd::QuitApp);
                                        }
                                    }
                                }
                                break;
                            }

                            if (screen_ok, ax_ok) != (last_screen, last_ax) {
                                last_screen = screen_ok;
                                last_ax = ax_ok;
                                router.emit_os_permissions_event();
                            }

                            let next_kind = match current_kind {
                                MacosPermKind::Screen if screen_ok => {
                                    Some(MacosPermKind::Accessibility)
                                }
                                MacosPermKind::Accessibility if ax_ok => {
                                    Some(MacosPermKind::Screen)
                                }
                                MacosPermKind::Screen | MacosPermKind::Accessibility => None,
                            };

                            if let Some(chained_kind) = next_kind {
                                current_kind = chained_kind;
                                if let Some(service) =
                                    missing_macos_tcc_service(chained_kind, screen_ok, ax_ok)
                                {
                                    let _ = tokio::task::spawn_blocking(move || {
                                        reset_macos_tcc_service(service);
                                    })
                                    .await;
                                }
                                if router.shutdown_once.load(Ordering::Acquire)
                                    || router.perm_flow_gen.load(Ordering::Acquire) != flow_gen
                                {
                                    break;
                                }
                                let _ = std::process::Command::new("/usr/bin/open")
                                    .arg(current_kind.settings_url())
                                    .spawn();
                                if has_bundle {
                                    router.emit_ui_cmd(DesktopUiCmd::ShowMacosPermHelper {
                                        kind: current_kind,
                                        chained: true,
                                    });
                                }
                            }
                        }
                    }
                }

                if has_bundle && !closed_helper {
                    if let Some(router) = weak.upgrade() {
                        if !router.shutdown_once.load(Ordering::Acquire)
                            && router.perm_flow_gen.load(Ordering::Acquire) == flow_gen
                        {
                            router.emit_ui_cmd(DesktopUiCmd::CloseMacosPermHelper);
                        }
                    }
                }
            });
        }
    }

    pub fn sync_lan_scan_context(&self) {
        sync_lan_scan_context_to_handle(&self.lan, &self.store);
    }

    fn sync_discovered_peer_macs(&self, peers: &[iwr_lan::LanPeer]) {
        if let Ok((recents_changed, book_changed)) = self.store.merge_discovered_peer_macs(peers) {
            if recents_changed {
                if let Ok(val) = serde_json::to_value(self.store.list_recents()) {
                    self.emit_event("library:recents-changed", val);
                }
            }
            if book_changed {
                if let Ok(val) = serde_json::to_value(self.store.list_address_book()) {
                    self.emit_event("library:book-changed", val);
                }
            }
        }
    }

    fn lookup_live_peer_mac(&self, fingerprint: Option<&str>) -> Option<String> {
        let fp = fingerprint?.trim();
        if fp.is_empty() {
            return None;
        }
        self.lan
            .peers()
            .into_iter()
            .find(|p| p.fingerprint.eq_ignore_ascii_case(fp))
            .and_then(|p| p.mac)
    }

    fn current_host(&self) -> Option<Arc<HostRuntime>> {
        self.host.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn emit_event(&self, event: &str, payload: Value) {
        let envelope = IpcEventEnvelope {
            msg_type: "event",
            event: event.to_string(),
            payload,
        };
        if let Some(ref cb) = self.on_event {
            cb(envelope.clone());
        }
        if let Some(ref ui_cb) = self.on_ui_cmd {
            if let Ok(json) = serde_json::to_string(&envelope) {
                ui_cb(DesktopUiCmd::BroadcastEvent {
                    json: escape_js_json(json),
                });
            }
        }
    }

    pub fn emit_ui_cmd(&self, cmd: DesktopUiCmd) {
        if let Some(ref ui_cb) = self.on_ui_cmd {
            ui_cb(cmd);
        }
    }

    pub fn spawn_rpc(self: &Arc<Self>, webview_id: String, raw_json: String) {
        let router = self.clone();
        self.rt_handle.spawn_blocking(move || {
            let response = router.handle_rpc_json(&webview_id, &raw_json);
            if let Ok(json) = serde_json::to_string(&response) {
                router.emit_ui_cmd(DesktopUiCmd::DeliverReply {
                    webview_id,
                    json: escape_js_json(json),
                });
            }
        });
    }

    pub fn handle_rpc_json(self: &Arc<Self>, webview_id: &str, raw_json: &str) -> IpcResponse {
        let req: IpcRequest = match serde_json::from_str(raw_json) {
            Ok(r) => r,
            Err(err) => {
                return IpcResponse::failure(0, format!("invalid JSON-RPC payload: {err}"));
            }
        };
        match self.dispatch(webview_id, &req.method, req.params) {
            Ok(val) => IpcResponse::success(req.id, val),
            Err(err) => IpcResponse::failure(req.id, err),
        }
    }

    fn dispatch(
        self: &Arc<Self>,
        webview_id: &str,
        method: &str,
        params: Value,
    ) -> Result<Value, String> {
        match method {
            "app.bootstrap" => {
                let settings = self.store.get_settings();
                let listen_status = self.listen_status();
                Ok(json!({
                    "platform": Platform::current(),
                    "appVersion": env!("CARGO_PKG_VERSION"),
                    "clientId": self.store.client_id(),
                    "settings": settings,
                    "listenStatus": listen_status,
                }))
            }
            "app.consumeInitialDeepLink" => {
                let link = self
                    .initial_deep_link
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .take();
                serde_json::to_value(link).map_err(|e| e.to_string())
            }
            "app.openExternal" => {
                let url_str = params
                    .get("url")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "missing url parameter".to_string())?;
                open_external_url(url_str)?;
                Ok(json!({ "ok": true }))
            }
            "app.quit" => {
                self.emit_ui_cmd(DesktopUiCmd::QuitApp);
                Ok(json!({ "ok": true }))
            }

            // --- Settings & live Host/LAN reconfiguration --------------------
            "settings.get" => {
                serde_json::to_value(self.store.get_settings()).map_err(|e| e.to_string())
            }
            "settings.update" => {
                let patch: SettingsPatch = serde_json::from_value(params)
                    .map_err(|e| format!("invalid settings patch: {e}"))?;
                let has_valid_port_patch = patch.listen_port.is_some_and(|p| p >= 1024);

                let (updated, theme_changed) = {
                    let _reconfig_guard =
                        self.reconfig_lock.lock().unwrap_or_else(|e| e.into_inner());
                    let prev_settings = self.store.get_settings();
                    if let Some(ref am) = patch.accept_methods {
                        let next_pw = am.password.unwrap_or(prev_settings.accept_methods.password);
                        let next_ap = am.approve.unwrap_or(prev_settings.accept_methods.approve);
                        if !next_pw && !next_ap {
                            return Err(
                                "at least one accept method (password or approve) must remain enabled"
                                    .to_string(),
                            );
                        }
                    }

                    // Pre-validate port availability BEFORE mutating OS autostart or persisting any
                    // fields in the store so port conflicts fail atomically without partial state.
                    let pre_status = self.listen_status();
                    if !self.shutdown_once.load(Ordering::Acquire) && has_valid_port_patch {
                        if let Some(req_port) = patch.listen_port {
                            if pre_status.listening && req_port != 0 && pre_status.port != req_port
                            {
                                if let Err(err) = std::net::TcpListener::bind(("0.0.0.0", req_port))
                                {
                                    return Err(format!("端口 {} 已被占用: {err}", req_port));
                                }
                            }
                        }
                    }

                    let requested_auto_start = patch.auto_start;
                    if self.manage_os_autostart {
                        if let Some(req_auto) = requested_auto_start {
                            crate::autostart::sync_autostart(req_auto)
                                .map_err(|e| format!("failed to sync OS autostart: {e}"))?;
                        }
                    }
                    let outcome = match self.store.update_settings(patch) {
                        Ok(o) => o,
                        Err(e) => {
                            if self.manage_os_autostart {
                                if let Some(req_auto) = requested_auto_start {
                                    if req_auto != prev_settings.auto_start {
                                        let _ = crate::autostart::sync_autostart(
                                            prev_settings.auto_start,
                                        );
                                    }
                                }
                            }
                            return Err(format!("failed to persist settings: {e}"));
                        }
                    };
                    let latest = self.store.get_settings();

                    if !self.shutdown_once.load(Ordering::Acquire) {
                        let cur_status = self.listen_status();
                        let should_rebind = (outcome.port_changed
                            && outcome.previous_port != latest.listen_port)
                            || (!cur_status.listening && has_valid_port_patch)
                            || (cur_status.listening
                                && has_valid_port_patch
                                && cur_status.port != latest.listen_port);

                        if should_rebind {
                            let _enter = self.rt_handle.enter();
                            let next_gen = self.host_gen.fetch_add(1, Ordering::AcqRel) + 1;

                            // Shut down previous HostRuntime before binding new port
                            let prev_host = {
                                let mut guard =
                                    self.host.write().unwrap_or_else(|e| e.into_inner());
                                guard.take()
                            };
                            if let Some(old) = prev_host {
                                old.shutdown();
                            }
                            self.active_outbound_viewers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.privacy_curtain_active.store(false, Ordering::Release);
                            self.last_connected_sessions.store(0, Ordering::Release);

                            let perm_pw = self.store.permanent_password();
                            let (new_host, new_status) = start_host_instance(
                                &self.identity,
                                &self.fingerprint,
                                &latest,
                                perm_pw.as_deref(),
                                latest.listen_port,
                                &self.host_flags,
                            );

                            // If switching from an active listener failed due to a post-probe bind
                            // race, roll back all settings + OS autostart and restore the prior port.
                            if new_host.is_none()
                                && cur_status.listening
                                && cur_status.port != latest.listen_port
                                && !self.shutdown_once.load(Ordering::Acquire)
                            {
                                let err_msg = new_status.error.clone().unwrap_or_else(|| {
                                    format!("端口 {} 不可用", latest.listen_port)
                                });
                                let _ = self.store.update_settings(SettingsPatch {
                                    listen_port: Some(prev_settings.listen_port),
                                    lan_discovery: Some(prev_settings.lan_discovery),
                                    device_name: Some(prev_settings.device_name.clone()),
                                    language: Some(prev_settings.language),
                                    theme: Some(prev_settings.theme),
                                    allow_incoming: Some(prev_settings.allow_incoming),
                                    accept_methods: Some(crate::store::AcceptMethodsPatch {
                                        password: Some(prev_settings.accept_methods.password),
                                        approve: Some(prev_settings.accept_methods.approve),
                                    }),
                                    temp_password_policy: Some(prev_settings.temp_password_policy),
                                    default_permissions: Some(crate::store::PermissionsPatch {
                                        control: Some(prev_settings.default_permissions.control),
                                        clipboard: Some(
                                            prev_settings.default_permissions.clipboard,
                                        ),
                                        files: Some(prev_settings.default_permissions.files),
                                        audio: Some(prev_settings.default_permissions.audio),
                                        terminal: Some(prev_settings.default_permissions.terminal),
                                    }),
                                    quality: Some(prev_settings.quality.clone()),
                                    auto_start: Some(prev_settings.auto_start),
                                    share_audio: Some(prev_settings.share_audio),
                                    clipboard_sync: Some(prev_settings.clipboard_sync),
                                    viewer: Some(crate::store::ViewerSettingsPatch {
                                        scale_mode: Some(prev_settings.viewer.scale_mode),
                                        show_stats: Some(prev_settings.viewer.show_stats),
                                        touch_mode: Some(prev_settings.viewer.touch_mode),
                                        keyboard_popup_mode: Some(
                                            prev_settings.viewer.keyboard_popup_mode,
                                        ),
                                        shortcut_grab_enabled: Some(
                                            prev_settings.viewer.shortcut_grab_enabled,
                                        ),
                                    }),
                                    close_behavior: Some(prev_settings.close_behavior),
                                    privacy_curtain_policy: Some(
                                        prev_settings.privacy_curtain_policy,
                                    ),
                                    auto_lock_on_disconnect: Some(
                                        prev_settings.auto_lock_on_disconnect,
                                    ),
                                    allow_remote_unlock: Some(prev_settings.allow_remote_unlock),
                                    require_auth_for_saved_password: Some(
                                        prev_settings.require_auth_for_saved_password,
                                    ),
                                    vdd_guide_seen: Some(prev_settings.vdd_guide_seen),
                                    vdd_banner_dismissed: Some(prev_settings.vdd_banner_dismissed),
                                    relay_url: Some(
                                        prev_settings.relay_url.clone().unwrap_or_default(),
                                    ),
                                    relay_token: Some(
                                        prev_settings.relay_token.clone().unwrap_or_default(),
                                    ),
                                });
                                if self.manage_os_autostart
                                    && requested_auto_start
                                        .is_some_and(|req| req != prev_settings.auto_start)
                                {
                                    let _ =
                                        crate::autostart::sync_autostart(prev_settings.auto_start);
                                }
                                let (restored_host, restored_status) = start_host_instance(
                                    &self.identity,
                                    &self.fingerprint,
                                    &prev_settings,
                                    perm_pw.as_deref(),
                                    cur_status.port,
                                    &self.host_flags,
                                );
                                if self.shutdown_once.load(Ordering::Acquire) {
                                    if let Some(h) = restored_host {
                                        h.shutdown();
                                    }
                                } else {
                                    let pw_snapshot =
                                        restored_host.as_ref().map(|h| h.get_passwords());
                                    if let Some(ref h) = restored_host {
                                        self.sync_outbound_targets_to_host(h);
                                        self.spawn_host_listener(h.subscribe_events(), next_gen);
                                    }
                                    {
                                        let mut h_guard =
                                            self.host.write().unwrap_or_else(|e| e.into_inner());
                                        *h_guard = restored_host;
                                    }
                                    {
                                        let mut st_guard = self
                                            .listen_status
                                            .write()
                                            .unwrap_or_else(|e| e.into_inner());
                                        *st_guard = restored_status.clone();
                                    }
                                    self.lan.set_beacon_info(build_beacon_if_active(
                                        &self.fingerprint,
                                        &prev_settings,
                                        &restored_status,
                                        self.host_flags.fake_capture,
                                    ));
                                    if let Ok(st_val) = serde_json::to_value(&restored_status) {
                                        self.emit_event("host:listen-status", st_val);
                                    }
                                    if let Some(pws) = pw_snapshot {
                                        if let Ok(pw_val) = serde_json::to_value(&pws) {
                                            self.emit_event("host:passwords", pw_val);
                                        }
                                    }
                                }
                                return Err(err_msg);
                            }

                            if self.shutdown_once.load(Ordering::Acquire) {
                                if let Some(h) = new_host {
                                    h.shutdown();
                                }
                            } else {
                                let pw_snapshot = new_host.as_ref().map(|h| h.get_passwords());
                                if let Some(ref h) = new_host {
                                    self.sync_outbound_targets_to_host(h);
                                    self.spawn_host_listener(h.subscribe_events(), next_gen);
                                }
                                {
                                    let mut h_guard =
                                        self.host.write().unwrap_or_else(|e| e.into_inner());
                                    *h_guard = new_host;
                                }
                                {
                                    let mut st_guard = self
                                        .listen_status
                                        .write()
                                        .unwrap_or_else(|e| e.into_inner());
                                    *st_guard = new_status.clone();
                                }

                                self.lan.set_beacon_info(build_beacon_if_active(
                                    &self.fingerprint,
                                    &latest,
                                    &new_status,
                                    self.host_flags.fake_capture,
                                ));
                                if let Ok(st_val) = serde_json::to_value(&new_status) {
                                    self.emit_event("host:listen-status", st_val);
                                }
                                if let Some(pws) = pw_snapshot {
                                    if let Ok(pw_val) = serde_json::to_value(&pws) {
                                        self.emit_event("host:passwords", pw_val);
                                    }
                                }
                            }
                        } else {
                            if let Some(host) = self.current_host() {
                                host.update_config(HostConfigPatch {
                                    device_name: Some(latest.device_name.clone()),
                                    allow_incoming: Some(latest.allow_incoming),
                                    lan_discovery: Some(latest.lan_discovery),
                                    accept_password: Some(latest.accept_methods.password),
                                    accept_approve: Some(latest.accept_methods.approve),
                                    default_permissions: Some(latest.default_permissions),
                                    quality: Some(latest.quality.clone()),
                                    share_audio: Some(latest.share_audio),
                                    clipboard_sync: Some(latest.clipboard_sync),
                                    temp_password_policy: Some(latest.temp_password_policy),
                                    auto_accept: None,
                                    privacy_curtain_policy: Some(latest.privacy_curtain_policy),
                                    auto_lock_on_disconnect: Some(latest.auto_lock_on_disconnect),
                                    allow_remote_unlock: Some(latest.allow_remote_unlock),
                                    relay_url: Some(latest.relay_url.clone().unwrap_or_default()),
                                    relay_token: Some(
                                        latest.relay_token.clone().unwrap_or_default(),
                                    ),
                                });
                            }
                            let relay_changed = latest.relay_url != prev_settings.relay_url;
                            if relay_changed {
                                let next_relay_ep =
                                    resolve_host_relay_endpoint(&latest, &self.fingerprint);
                                {
                                    let mut st_guard = self
                                        .listen_status
                                        .write()
                                        .unwrap_or_else(|e| e.into_inner());
                                    st_guard.relay_url = next_relay_ep;
                                }
                                if let Ok(st_val) = serde_json::to_value(self.listen_status()) {
                                    self.emit_event("host:listen-status", st_val);
                                }
                            }
                            self.lan.set_beacon_info(build_beacon_if_active(
                                &self.fingerprint,
                                &latest,
                                &cur_status,
                                self.host_flags.fake_capture,
                            ));
                        }
                    }
                    (latest, outcome.theme_changed)
                };

                self.sync_lan_scan_context();

                if theme_changed {
                    self.emit_ui_cmd(DesktopUiCmd::SyncTheme {
                        is_dark: matches!(updated.theme, crate::store::ThemeSetting::Dark),
                    });
                }

                let val = serde_json::to_value(&updated).map_err(|e| e.to_string())?;
                self.emit_event("settings:changed", val.clone());
                Ok(val)
            }

            // --- LAN Discovery & Wake-on-LAN ---------------------------------
            "lan.list" => {
                let raw_peers = self.lan.peers();
                self.sync_discovered_peer_macs(&raw_peers);
                let peers: Vec<LanPeerDto> =
                    raw_peers.into_iter().map(LanPeerDto::from).collect();
                serde_json::to_value(peers).map_err(|e| e.to_string())
            }
            "lan.probe" => {
                self.sync_lan_scan_context();
                self.lan.probe_now();
                Ok(json!({ "ok": true }))
            }
            "wake_on_lan" | "lan.wakeOnLan" => {
                let Some(mac) = params.get("mac").and_then(Value::as_str) else {
                    return Ok(json!({ "ok": false, "error": "missing mac parameter" }));
                };
                let broadcast_addr = params
                    .get("broadcastAddr")
                    .or_else(|| params.get("broadcast_addr"))
                    .and_then(Value::as_str);
                let port = match params.get("port") {
                    None | Some(Value::Null) => None,
                    Some(v) => match v
                        .as_u64()
                        .and_then(|n| u16::try_from(n).ok())
                        .filter(|&p| p > 0)
                    {
                        Some(p) => Some(p),
                        None => {
                            return Ok(json!({
                                "ok": false,
                                "error": "invalid port parameter"
                            }))
                        }
                    },
                };
                match iwr_lan::send_wake_on_lan(mac, broadcast_addr, port) {
                    Ok(report) => Ok(json!({
                        "ok": true,
                        "mac": report.mac,
                        "packetsSent": report.packets_sent,
                    })),
                    Err(err) => Ok(json!({
                        "ok": false,
                        "error": err.to_string(),
                    })),
                }
            }

            // --- Host Controls -----------------------------------------------
            "host.listenStatus" => {
                serde_json::to_value(self.listen_status()).map_err(|e| e.to_string())
            }
            "host.shareLink" => {
                let include_password = params
                    .get("includePassword")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                let scheme = match params.get("webOrigin").and_then(Value::as_str) {
                    Some(origin) if !origin.trim().is_empty() => {
                        iwr_protocol::LinkScheme::WebOrigin(origin.trim().to_string())
                    }
                    _ => iwr_protocol::LinkScheme::Iwr,
                };
                let link = self.build_share_connect_link(scheme, include_password)?;
                Ok(json!({ "link": link }))
            }
            "host.passwords" => {
                let snap = match self.current_host() {
                    Some(h) => h.get_passwords(),
                    None => PasswordSnapshot {
                        temp: String::new(),
                        has_permanent: self.store.permanent_password().is_some(),
                    },
                };
                serde_json::to_value(snap).map_err(|e| e.to_string())
            }
            "host.refresh" => {
                let host = self
                    .current_host()
                    .ok_or_else(|| "host listener is not active".to_string())?;
                let fresh = host.refresh_temp_password();
                Ok(Value::String(fresh))
            }
            "host.setPermanent" => {
                let pw_opt = match params.get("password") {
                    None | Some(Value::Null) => None,
                    Some(Value::String(s)) if s.is_empty() => None,
                    Some(Value::String(s)) => {
                        let chars = s.chars().count();
                        if chars < 6 {
                            return Err(
                                "permanent password must be at least 6 characters".to_string()
                            );
                        }
                        if chars > 128 {
                            return Err(
                                "permanent password must not exceed 128 characters".to_string()
                            );
                        }
                        Some(s.clone())
                    }
                    _ => return Err("invalid password parameter".to_string()),
                };

                let (updated_settings, host_was_active) = {
                    let _reconfig_guard =
                        self.reconfig_lock.lock().unwrap_or_else(|e| e.into_inner());
                    let host = self.current_host();
                    if let Some(ref h) = host {
                        h.set_permanent_password(pw_opt.as_deref())?;
                    }
                    let updated = self
                        .store
                        .set_permanent_password(pw_opt)
                        .map_err(|e| format!("failed to persist permanent password: {e}"))?;
                    (updated, host.is_some())
                };
                if !host_was_active {
                    let snap = PasswordSnapshot {
                        temp: String::new(),
                        has_permanent: updated_settings.permanent_password_set,
                    };
                    if let Ok(pw_val) = serde_json::to_value(&snap) {
                        self.emit_event("host:passwords", pw_val);
                    }
                }
                if let Ok(s_val) = serde_json::to_value(&updated_settings) {
                    self.emit_event("settings:changed", s_val);
                }
                Ok(json!({ "ok": true }))
            }
            "host.sessions" => {
                let list = self
                    .current_host()
                    .map(|h| h.list_sessions())
                    .unwrap_or_default();
                serde_json::to_value(list).map_err(|e| e.to_string())
            }
            "host.disconnect" => {
                let session_id = params
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "missing sessionId".to_string())?;
                if let Some(host) = self.current_host() {
                    host.disconnect_session(session_id);
                }
                Ok(json!({ "ok": true }))
            }
            "host.disconnectAll" => {
                if let Some(host) = self.current_host() {
                    host.disconnect_all();
                }
                Ok(json!({ "ok": true }))
            }
            "host.getIncoming" => {
                let session_id = params
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "missing sessionId".to_string())?;
                let now = now_epoch_ms();
                let found = {
                    let mut guard = self
                        .pending_approvals
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    guard.retain(|_, req| req.expires_at > now);
                    guard.get(session_id).cloned()
                };
                serde_json::to_value(found).map_err(|e| e.to_string())
            }
            "host.respondIncoming" => {
                let session_id = params
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "missing sessionId".to_string())?
                    .to_string();
                let accept = params
                    .get("accept")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                {
                    let mut guard = self
                        .pending_approvals
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    guard.remove(&session_id);
                }
                if let Some(host) = self.current_host() {
                    host.respond_approval(&session_id, accept);
                }
                self.emit_ui_cmd(DesktopUiCmd::CloseApprovalWindow { session_id });
                Ok(json!({ "ok": true }))
            }
            "host.osPermissions" => {
                #[cfg(target_os = "macos")]
                {
                    let (screen_ok, acc_ok) = probe_macos_permissions_live();
                    let screen = if screen_ok { "granted" } else { "denied" };
                    let accessibility = if acc_ok { "granted" } else { "denied" };
                    Ok(json!({
                        "screen": screen,
                        "accessibility": accessibility,
                    }))
                }
                #[cfg(not(target_os = "macos"))]
                {
                    Ok(json!({
                        "screen": "granted",
                        "accessibility": "granted",
                    }))
                }
            }
            "host.openOsPermissionSettings" => {
                #[cfg(target_os = "macos")]
                {
                    let kind_str = params
                        .get("kind")
                        .and_then(Value::as_str)
                        .unwrap_or("screen");
                    let kind = if kind_str == "accessibility" {
                        crate::macos_perm_helper::MacosPermKind::Accessibility
                    } else {
                        crate::macos_perm_helper::MacosPermKind::Screen
                    };
                    self.start_macos_perm_flow(kind);
                }
                #[cfg(not(target_os = "macos"))]
                let _ = params;
                Ok(json!({ "ok": true }))
            }
            "host.resetOsPermissions" => {
                #[cfg(target_os = "macos")]
                {
                    let kind = params.get("kind").and_then(Value::as_str).unwrap_or("all");
                    let reset_screen = kind == "screen" || kind == "all";
                    let reset_acc = kind == "accessibility" || kind == "all";
                    if reset_screen {
                        reset_macos_tcc_service("ScreenCapture");
                    }
                    if reset_acc {
                        reset_macos_tcc_service("Accessibility");
                    }
                    self.emit_os_permissions_event();
                    let target_kind = if reset_screen {
                        crate::macos_perm_helper::MacosPermKind::Screen
                    } else {
                        crate::macos_perm_helper::MacosPermKind::Accessibility
                    };
                    self.start_macos_perm_flow(target_kind);
                }
                #[cfg(not(target_os = "macos"))]
                let _ = params;
                Ok(json!(true))
            }
            "host.vdStatus" | "host.getVirtualDisplayState" => {
                let status = self
                    .current_host()
                    .map(|h| h.virtual_display_status())
                    .unwrap_or_else(default_unavailable_vd_status);
                serialize_vd_status_with_snug(status)
            }
            "host.vdProbe" => {
                let (status, diag) = self
                    .current_host()
                    .map(|h| h.probe_virtual_display())
                    .unwrap_or_else(|| {
                        (
                            default_unavailable_vd_status(),
                            VdHostDiagnostics::default(),
                        )
                    });
                let status_val = serialize_vd_status_with_snug(status.clone())?;
                self.emit_event("host:vd-status", status_val.clone());

                #[cfg(target_os = "macos")]
                let (snug_installed, snug_running, snug_configured_screens) = (
                    iwr_host::snug_bridge::is_snug_installed(),
                    iwr_host::snug_bridge::is_snug_running(),
                    iwr_host::snug_bridge::load_snug_configured_screens().len(),
                );

                #[cfg(target_os = "macos")]
                let ready = !status.displays.is_empty()
                    || (snug_installed && snug_running)
                    || (status.supported && !snug_installed);
                #[cfg(not(target_os = "macos"))]
                let ready = status.supported;

                #[derive(Serialize)]
                #[serde(rename_all = "camelCase")]
                struct VdProbeResponse {
                    platform: Platform,
                    status: Value,
                    ready: bool,
                    #[serde(skip_serializing_if = "Option::is_none")]
                    parsec_vdd_ready: Option<bool>,
                    #[serde(skip_serializing_if = "Option::is_none")]
                    mtt_vdd_ready: Option<bool>,
                    #[serde(skip_serializing_if = "Option::is_none")]
                    mtt_vdd_installed: Option<bool>,
                    #[serde(skip_serializing_if = "Option::is_none")]
                    winget_available: Option<bool>,
                    #[serde(skip_serializing_if = "Option::is_none")]
                    snug_installed: Option<bool>,
                    #[serde(skip_serializing_if = "Option::is_none")]
                    snug_running: Option<bool>,
                    #[serde(skip_serializing_if = "Option::is_none")]
                    snug_configured_screens: Option<usize>,
                    #[serde(skip_serializing_if = "Option::is_none")]
                    linux_display_env: Option<&'static str>,
                    companion_displays: Vec<iwr_protocol::DisplayInfo>,
                }

                let resp = VdProbeResponse {
                    platform: Platform::current(),
                    status: status_val,
                    ready,
                    #[cfg(windows)]
                    parsec_vdd_ready: Some(diag.parsec_vdd_ready),
                    #[cfg(not(windows))]
                    parsec_vdd_ready: None,
                    #[cfg(windows)]
                    mtt_vdd_ready: Some(diag.mtt_vdd_ready),
                    #[cfg(not(windows))]
                    mtt_vdd_ready: None,
                    #[cfg(windows)]
                    mtt_vdd_installed: Some(diag.mtt_vdd_installed),
                    #[cfg(not(windows))]
                    mtt_vdd_installed: None,
                    #[cfg(windows)]
                    winget_available: Some(detect_winget_available()),
                    #[cfg(not(windows))]
                    winget_available: None,
                    #[cfg(target_os = "macos")]
                    snug_installed: Some(snug_installed),
                    #[cfg(not(target_os = "macos"))]
                    snug_installed: None,
                    #[cfg(target_os = "macos")]
                    snug_running: Some(snug_running),
                    #[cfg(not(target_os = "macos"))]
                    snug_running: None,
                    #[cfg(target_os = "macos")]
                    snug_configured_screens: Some(snug_configured_screens),
                    #[cfg(not(target_os = "macos"))]
                    snug_configured_screens: None,
                    #[cfg(target_os = "linux")]
                    linux_display_env: Some(detect_linux_display_env()),
                    #[cfg(not(target_os = "linux"))]
                    linux_display_env: None,
                    companion_displays: diag.companion_displays,
                };
                serde_json::to_value(resp).map_err(|e| e.to_string())
            }
            "host.vdInstallDriver" => {
                let target = params.get("target").and_then(Value::as_str);
                let pkg_id = match target {
                    Some("parsec-vdd") => "Parsec.ParsecVDD",
                    Some("mtt-vdd") => "VirtualDrivers.Virtual-Display-Driver",
                    _ => return Err("invalid virtual display driver target".to_string()),
                };
                #[cfg(not(windows))]
                {
                    let _ = pkg_id;
                    Ok(json!({ "ok": false, "launched": false, "error": "unsupported_platform" }))
                }
                #[cfg(windows)]
                {
                    if !detect_winget_available() {
                        return Ok(json!({
                            "ok": false,
                            "launched": false,
                            "error": "winget_unavailable",
                        }));
                    }
                    Ok(launch_elevated_winget_install(pkg_id))
                }
            }
            "host.launchSnug" => {
                let ok = iwr_host::snug_bridge::launch_snug_app();
                if ok {
                    let status = self
                        .current_host()
                        .map(|h| h.virtual_display_status())
                        .unwrap_or_else(default_unavailable_vd_status);
                    if let Ok(val) = serialize_vd_status_with_snug(status) {
                        self.emit_event("host:vd-status", val);
                    }
                }
                Ok(json!(ok))
            }
            "host.vdCreate" => {
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct VdCreateSpec {
                    preset: VirtualDisplayPreset,
                    width: Option<u32>,
                    height: Option<u32>,
                    #[serde(alias = "scale")]
                    scale_factor: Option<f64>,
                }
                let spec: VdCreateSpec = serde_json::from_value(params)
                    .map_err(|e| format!("invalid virtual display spec: {e}"))?;
                let created = self.current_host().and_then(|h| {
                    h.create_manual_virtual_display(
                        spec.preset,
                        spec.width,
                        spec.height,
                        spec.scale_factor,
                    )
                });
                serde_json::to_value(created).map_err(|e| e.to_string())
            }
            "host.vdRemove" => {
                let display_id = params
                    .get("displayId")
                    .or_else(|| params.get("id"))
                    .and_then(Value::as_str)
                    .ok_or_else(|| "missing displayId".to_string())?;
                let removed = self
                    .current_host()
                    .is_some_and(|h| h.remove_manual_virtual_display(display_id));
                Ok(json!({ "removed": removed }))
            }
            "host.privacyPolicySet" => {
                let policy_val = params
                    .get("policy")
                    .cloned()
                    .ok_or_else(|| "missing policy".to_string())?;
                let policy: PrivacyCurtainPolicy = serde_json::from_value(policy_val)
                    .map_err(|e| format!("invalid privacy policy: {e}"))?;
                let effective = self
                    .current_host()
                    .map(|h| h.set_privacy_curtain_policy(policy))
                    .unwrap_or(policy);
                let updated = self
                    .store
                    .set_privacy_curtain_policy(effective)
                    .map_err(|e| format!("failed to persist privacy policy: {e}"))?;
                if let Ok(val) = serde_json::to_value(&updated) {
                    self.emit_event("settings:changed", val);
                }
                serde_json::to_value(effective).map_err(|e| e.to_string())
            }
            "host.privacySet" => {
                let enabled = params
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let target_policy = if enabled {
                    PrivacyCurtainPolicy::Always
                } else {
                    PrivacyCurtainPolicy::Off
                };
                let effective = self
                    .current_host()
                    .map(|h| h.set_privacy_curtain_policy(target_policy))
                    .unwrap_or(target_policy);
                let actual = effective != PrivacyCurtainPolicy::Off;
                if let Ok(updated) = self.store.set_privacy_curtain_policy(effective) {
                    if let Ok(val) = serde_json::to_value(&updated) {
                        self.emit_event("settings:changed", val);
                    }
                }
                Ok(Value::Bool(actual))
            }
            "host.winlogonServiceStatus" => {
                serde_json::to_value(crate::win_service::query_service_status())
                    .map_err(|e| e.to_string())
            }
            "host.installWinlogonService" => {
                serde_json::to_value(crate::win_service::install_service_elevated())
                    .map_err(|e| e.to_string())
            }

            // --- Library & Saved Passwords -----------------------------------
            "library.hasSavedPassword" => {
                let key = params
                    .get("key")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "missing key".to_string())?;
                Ok(json!({ "hasSaved": self.store.has_saved_password(key) }))
            }
            "library.getSavedPassword" => {
                let key = params
                    .get("key")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "missing key".to_string())?;
                serde_json::to_value(self.store.get_saved_password(key)).map_err(|e| e.to_string())
            }
            "library.setSavedPassword" => {
                let key = params
                    .get("key")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "missing key".to_string())?;
                let pw = params
                    .get("password")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned);
                self.store
                    .set_saved_password(key, pw)
                    .map_err(|e| format!("failed to save password: {e}"))?;
                Ok(json!({ "ok": true }))
            }
            "library.getSavedUnlockMeta" => {
                let fp = params
                    .get("fingerprint")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "missing fingerprint".to_string())?;
                let (has_saved, auto_unlock) = self.store.get_saved_unlock_meta(fp);
                Ok(json!({ "hasSaved": has_saved, "autoUnlock": auto_unlock }))
            }
            "library.getSavedUnlockCredential" => {
                let fp = params
                    .get("fingerprint")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "missing fingerprint".to_string())?;
                let (has_saved, _) = self.store.get_saved_unlock_meta(fp);
                if !has_saved {
                    return Ok(Value::Null);
                }
                if self.store.get_settings().require_auth_for_saved_password {
                    let reason = params.get("reason").and_then(Value::as_str).unwrap_or("");
                    let session_scope_id = params.get("sessionScopeId").and_then(Value::as_str);
                    let target_key = params.get("targetKey").and_then(Value::as_str);
                    let norm_fp = fp.trim().to_ascii_lowercase();
                    let target = target_key
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(&norm_fp);
                    let auth = self
                        .local_auth
                        .authenticate(reason, session_scope_id, Some(target));
                    if !auth.ok {
                        return Err(auth.message.unwrap_or_else(|| {
                            auth.error
                                .unwrap_or("local authentication failed")
                                .to_string()
                        }));
                    }
                }
                serde_json::to_value(self.store.get_saved_unlock_credential(fp))
                    .map_err(|e| e.to_string())
            }
            "library.setSavedUnlockCredential" => {
                let fp = params
                    .get("fingerprint")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "missing fingerprint".to_string())?;
                let cred = params.get("cred").cloned();
                let is_clearing = match &cred {
                    None | Some(Value::Null) => true,
                    Some(Value::String(s)) => s.is_empty(),
                    Some(Value::Object(map)) => map
                        .get("password")
                        .and_then(Value::as_str)
                        .is_none_or(str::is_empty),
                    Some(_) => false,
                };
                if is_clearing {
                    let (has_saved, _) = self.store.get_saved_unlock_meta(fp);
                    if !has_saved {
                        return Ok(json!({ "ok": true }));
                    }
                    if self.store.get_settings().require_auth_for_saved_password {
                        let reason = params.get("reason").and_then(Value::as_str).unwrap_or("");
                        let session_scope_id = params.get("sessionScopeId").and_then(Value::as_str);
                        let target_key = params.get("targetKey").and_then(Value::as_str);
                        let norm_fp = fp.trim().to_ascii_lowercase();
                        let target = target_key
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .unwrap_or(&norm_fp);
                        let auth = self
                            .local_auth
                            .authenticate(reason, session_scope_id, Some(target));
                        if !(auth.ok || matches!(auth.error, Some("not_configured" | "unavailable"))) {
                            return Err(auth.message.unwrap_or_else(|| {
                                auth.error
                                    .unwrap_or("local authentication failed")
                                    .to_string()
                            }));
                        }
                    }
                }
                self.store
                    .set_saved_unlock_credential(fp, if is_clearing { None } else { cred })
                    .map_err(|e| format!("failed to save unlock credential: {e}"))?;
                Ok(json!({ "ok": true }))
            }
            "security.authenticateLocalOwner" => {
                let reason = params.get("reason").and_then(Value::as_str).unwrap_or("");
                let session_scope_id = params.get("sessionScopeId").and_then(Value::as_str);
                let target_key = params.get("targetKey").and_then(Value::as_str);
                let resp = self
                    .local_auth
                    .authenticate(reason, session_scope_id, target_key);
                serde_json::to_value(resp).map_err(|e| e.to_string())
            }
            "security.clearLocalAuthSession" => {
                let session_scope_id = params.get("sessionScopeId").and_then(Value::as_str);
                self.local_auth.clear_session(session_scope_id);
                Ok(json!({ "ok": true }))
            }
            "library.readSavedUnlockCredentialAuthenticated" => {
                let fp = params
                    .get("fingerprint")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "missing fingerprint".to_string())?;
                let reason = params.get("reason").and_then(Value::as_str).unwrap_or("");
                let session_scope_id = params.get("sessionScopeId").and_then(Value::as_str);
                let target_key = params.get("targetKey").and_then(Value::as_str);

                let (has_saved, _) = self.store.get_saved_unlock_meta(fp);
                if !has_saved {
                    return Ok(json!({ "ok": false, "error": "not_found" }));
                }
                let target = target_key.filter(|s| !s.trim().is_empty()).unwrap_or(fp);
                let auth = self
                    .local_auth
                    .authenticate(reason, session_scope_id, Some(target));
                if !auth.ok {
                    return serde_json::to_value(auth).map_err(|e| e.to_string());
                }
                let Some(cred) = self.store.get_saved_unlock_credential(fp) else {
                    return Ok(json!({ "ok": false, "error": "not_found" }));
                };
                let (pw, auto_unlock) = match cred {
                    Value::Object(mut map) => {
                        let pw = map
                            .get("password")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        let auto = map
                            .get("autoUnlock")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        if let Some(Value::String(ref mut s)) = map.get_mut("password") {
                            // SAFETY: replacing bytes with NUL keeps valid UTF-8.
                            for b in unsafe { s.as_bytes_mut() } {
                                unsafe { std::ptr::write_volatile(b, 0) };
                            }
                        }
                        (pw, auto)
                    }
                    Value::String(pw) => (pw, false),
                    _ => return Ok(json!({ "ok": false, "error": "not_found" })),
                };
                if pw.is_empty() {
                    return Ok(json!({ "ok": false, "error": "not_found" }));
                }
                Ok(json!({ "ok": true, "password": pw, "autoUnlock": auto_unlock }))
            }
            "library.updateSavedUnlockAuto" => {
                let fp = params
                    .get("fingerprint")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "missing fingerprint".to_string())?;
                let auto_unlock = params
                    .get("autoUnlock")
                    .and_then(Value::as_bool)
                    .ok_or_else(|| "missing autoUnlock".to_string())?;
                let reason = params.get("reason").and_then(Value::as_str).unwrap_or("");
                let session_scope_id = params.get("sessionScopeId").and_then(Value::as_str);
                let target_key = params.get("targetKey").and_then(Value::as_str);

                let (has_saved, _) = self.store.get_saved_unlock_meta(fp);
                if !has_saved {
                    return Ok(json!({ "ok": false, "error": "failed", "message": "not_found" }));
                }
                if auto_unlock {
                    let target = target_key.filter(|s| !s.trim().is_empty()).unwrap_or(fp);
                    let auth =
                        self.local_auth
                            .authenticate(reason, session_scope_id, Some(target));
                    if !auth.ok {
                        return serde_json::to_value(auth).map_err(|e| e.to_string());
                    }
                }
                match self.store.set_saved_unlock_auto(fp, auto_unlock) {
                    Ok(true) => Ok(json!({ "ok": true })),
                    Ok(false) => {
                        Ok(json!({ "ok": false, "error": "failed", "message": "not_found" }))
                    }
                    Err(e) => Ok(json!({ "ok": false, "error": "failed", "message": e })),
                }
            }
            "library.removeSavedUnlockCredential" => {
                let fp = params
                    .get("fingerprint")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "missing fingerprint".to_string())?;
                let reason = params.get("reason").and_then(Value::as_str).unwrap_or("");
                let session_scope_id = params.get("sessionScopeId").and_then(Value::as_str);
                let target_key = params.get("targetKey").and_then(Value::as_str);

                let (has_saved, _) = self.store.get_saved_unlock_meta(fp);
                if !has_saved {
                    return Ok(json!({ "ok": true }));
                }
                let target = target_key.filter(|s| !s.trim().is_empty()).unwrap_or(fp);
                let auth = self
                    .local_auth
                    .authenticate(reason, session_scope_id, Some(target));
                if auth.ok || matches!(auth.error, Some("not_configured" | "unavailable")) {
                    self.store
                        .set_saved_unlock_credential(fp, None)
                        .map_err(|e| format!("failed to remove unlock credential: {e}"))?;
                    Ok(json!({ "ok": true }))
                } else {
                    serde_json::to_value(auth).map_err(|e| e.to_string())
                }
            }
            "library.listRecents" => {
                serde_json::to_value(self.store.list_recents()).map_err(|e| e.to_string())
            }
            "library.addRecent" => {
                let entry_val = params.get("entry").cloned().unwrap_or(params);
                let mut entry: RecentEntry = serde_json::from_value(entry_val)
                    .map_err(|e| format!("invalid recent entry: {e}"))?;
                if entry.mac.is_none() {
                    entry.mac = self.lookup_live_peer_mac(entry.fingerprint.as_deref());
                }
                self.store
                    .add_recent(entry)
                    .map_err(|e| format!("failed to save recent entry: {e}"))?;
                self.sync_lan_scan_context();
                if let Ok(val) = serde_json::to_value(self.store.list_recents()) {
                    self.emit_event("library:recents-changed", val);
                }
                Ok(json!({ "ok": true }))
            }
            "library.removeRecent" => {
                let key = params
                    .get("key")
                    .or_else(|| params.get("addrOrFp"))
                    .or_else(|| params.get("addr"))
                    .and_then(Value::as_str)
                    .ok_or_else(|| "missing key".to_string())?;
                self.store
                    .remove_recent(key)
                    .map_err(|e| format!("failed to remove recent: {e}"))?;
                self.sync_lan_scan_context();
                if let Ok(val) = serde_json::to_value(self.store.list_recents()) {
                    self.emit_event("library:recents-changed", val);
                }
                Ok(json!({ "ok": true }))
            }
            "library.listAddressBook" => {
                serde_json::to_value(self.store.list_address_book()).map_err(|e| e.to_string())
            }
            "library.upsertAddressBook" => {
                let entry_val = params.get("entry").cloned().unwrap_or(params);
                let mut entry: AddressBookEntry = serde_json::from_value(entry_val)
                    .map_err(|e| format!("invalid address book entry: {e}"))?;
                if entry.mac.is_none() {
                    let had_saved_mac = self
                        .store
                        .list_address_book()
                        .iter()
                        .any(|b| b.id == entry.id.trim() && b.mac.is_some());
                    if !had_saved_mac {
                        entry.mac = self.lookup_live_peer_mac(entry.fingerprint.as_deref());
                    }
                }
                self.store
                    .upsert_address_book(entry)
                    .map_err(|e| format!("failed to save address book entry: {e}"))?;
                self.sync_lan_scan_context();
                if let Ok(val) = serde_json::to_value(self.store.list_address_book()) {
                    self.emit_event("library:book-changed", val);
                }
                Ok(json!({ "ok": true }))
            }
            "library.removeAddressBook" => {
                let id = params
                    .get("id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "missing id".to_string())?;
                self.store
                    .remove_address_book(id)
                    .map_err(|e| format!("failed to remove address book entry: {e}"))?;
                self.sync_lan_scan_context();
                if let Ok(val) = serde_json::to_value(self.store.list_address_book()) {
                    self.emit_event("library:book-changed", val);
                }
                Ok(json!({ "ok": true }))
            }

            // --- Viewer Lifecycle --------------------------------------------
            "viewer.open" => {
                let vp_val = params.get("params").cloned().unwrap_or(params);
                let vp: ViewerParams = serde_json::from_value(vp_val)
                    .map_err(|e| format!("invalid viewer params: {e}"))?;
                let session_id = vp.session_id.clone();
                {
                    let mut guard = self
                        .pending_viewers
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    guard.insert(session_id.clone(), vp);
                }
                self.emit_ui_cmd(DesktopUiCmd::OpenViewerWindow { session_id });
                Ok(json!({ "ok": true }))
            }
            "viewer.takeParams" => {
                let session_id = params
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "missing sessionId".to_string())?;
                let taken = self
                    .pending_viewers
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(session_id);
                serde_json::to_value(taken).map_err(|e| e.to_string())
            }
            "viewer.reportTarget" => {
                let fp_opt = match params.get("fingerprint") {
                    None | Some(Value::Null) => None,
                    Some(Value::String(s)) => Some(
                        normalize_fingerprint(s)
                            .ok_or_else(|| "invalid fingerprint".to_string())?,
                    ),
                    Some(_) => return Err("invalid fingerprint".to_string()),
                };
                if let Some(target_fingerprint) = fp_opt {
                    let mode: SessionMode = match params.get("mode") {
                        Some(m) => serde_json::from_value(m.clone())
                            .map_err(|e| format!("invalid mode: {e}"))?,
                        None => SessionMode::Control,
                    };
                    let mut guard = self
                        .active_outbound_viewers
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    if mode.is_desktop_screen() {
                        guard.insert(
                            webview_id.to_string(),
                            OutboundViewerRecord {
                                target_fingerprint,
                                mode,
                            },
                        );
                    } else {
                        guard.remove(webview_id);
                    }
                } else {
                    self.active_outbound_viewers
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(webview_id);
                }
                self.sync_outbound_targets();
                Ok(json!({ "ok": true }))
            }
            "viewer.close" => {
                self.clear_outbound_viewer_for_webview(webview_id);
                self.emit_ui_cmd(DesktopUiCmd::CloseWindow {
                    webview_id: webview_id.to_string(),
                });
                Ok(json!({ "ok": true }))
            }
            "viewer.setFullscreen" => {
                let on = params.get("on").and_then(Value::as_bool).unwrap_or(false);
                self.emit_ui_cmd(DesktopUiCmd::SetFullscreen {
                    webview_id: webview_id.to_string(),
                    fullscreen: on,
                });
                Ok(json!({ "ok": true }))
            }
            "viewer.setShortcutGrabState" => {
                let enabled = params.get("enabled").and_then(Value::as_bool);
                let capture_eligible = params.get("captureEligible").and_then(Value::as_bool);
                let paused_by_escape = params.get("pausedByEscape").and_then(Value::as_bool);
                self.emit_ui_cmd(DesktopUiCmd::UpdateViewerShortcutGrab {
                    webview_id: webview_id.to_string(),
                    enabled,
                    capture_eligible,
                    paused_by_escape,
                });
                Ok(json!({ "ok": true }))
            }

            // --- Native Frameless Window Controls ----------------------------
            "window.minimize" => {
                self.emit_ui_cmd(DesktopUiCmd::MinimizeWindow {
                    webview_id: webview_id.to_string(),
                });
                Ok(json!({ "ok": true }))
            }
            "window.toggleMaximize" => {
                self.emit_ui_cmd(DesktopUiCmd::ToggleMaximizeWindow {
                    webview_id: webview_id.to_string(),
                });
                Ok(json!({ "ok": true }))
            }
            "window.close" => {
                self.clear_outbound_viewer_for_webview(webview_id);
                self.emit_ui_cmd(DesktopUiCmd::CloseWindow {
                    webview_id: webview_id.to_string(),
                });
                Ok(json!({ "ok": true }))
            }
            "window.drag" => {
                self.emit_ui_cmd(DesktopUiCmd::DragWindow {
                    webview_id: webview_id.to_string(),
                });
                Ok(json!({ "ok": true }))
            }
            "window.openMain" => {
                self.emit_ui_cmd(DesktopUiCmd::OpenMainWindow);
                Ok(json!({ "ok": true }))
            }
            "window.hideToTray" => {
                self.emit_ui_cmd(DesktopUiCmd::HideToTray {
                    webview_id: webview_id.to_string(),
                });
                Ok(json!({ "ok": true }))
            }
            "window.setBarExpanded" => {
                let expanded = params
                    .get("expanded")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                self.emit_ui_cmd(DesktopUiCmd::SetControlBarExpanded { expanded });
                Ok(json!({ "ok": true }))
            }

            // --- Clipboard ---------------------------------------------------
            "clipboard.read" => Ok(Value::String(self.clipboard.read_text())),
            "clipboard.readContent" => {
                if let Some(png) = self
                    .clipboard
                    .read_image_png()
                    .filter(|bytes| !bytes.is_empty() && bytes.len() <= CLIPBOARD_IMAGE_MAX_BYTES)
                {
                    Ok(json!({
                        "kind": "image",
                        "mime": "image/png",
                        "base64": encode_base64(&png),
                    }))
                } else {
                    let text = self.clipboard.read_text();
                    if text.is_empty() {
                        Ok(json!({ "kind": "empty" }))
                    } else {
                        Ok(json!({ "kind": "text", "text": text }))
                    }
                }
            }
            "clipboard.write" => {
                let text = params.get("text").and_then(Value::as_str).unwrap_or("");
                let ok = self.clipboard.write_from_controller(text);
                Ok(json!({ "ok": ok }))
            }
            "clipboard.writeImage" => {
                let b64 = params
                    .get("base64")
                    .or_else(|| params.get("pngBase64"))
                    .and_then(Value::as_str)
                    .ok_or_else(|| "missing base64".to_string())?;
                let bytes = decode_base64(b64).map_err(|_| "invalid base64 data".to_string())?;
                if bytes.is_empty() || bytes.len() > CLIPBOARD_IMAGE_MAX_BYTES {
                    return Ok(json!({ "ok": false }));
                }
                let ok = self.clipboard.write_image(&bytes);
                Ok(json!({ "ok": ok }))
            }

            // --- Sandboxed File Downloads ------------------------------------
            "files.saveDownload" => {
                let raw_name = params
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("download.bin");
                let b64 = params
                    .get("dataBase64")
                    .or_else(|| params.get("bytesBase64"))
                    .or_else(|| params.get("data"))
                    .and_then(Value::as_str)
                    .ok_or_else(|| "missing dataBase64".to_string())?;
                let bytes = decode_base64(b64).map_err(|_| "invalid base64 data".to_string())?;
                let saved = save_complete_download(
                    &self.host_flags.download_dir,
                    raw_name,
                    &bytes,
                    &self.download_finalize_lock,
                )?;
                Ok(json!({ "path": saved }))
            }
            "files.saveDownloadChunk" => {
                const MAX_ACTIVE_DOWNLOADS: usize = 64;
                let download_id = params
                    .get("downloadId")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "missing downloadId".to_string())?
                    .to_string();
                let raw_name = params
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("download.bin");
                let chunk_b64 = params
                    .get("chunkBase64")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "missing chunkBase64".to_string())?;
                let bytes =
                    decode_base64(chunk_b64).map_err(|_| "invalid chunkBase64".to_string())?;

                let dl_key = (webview_id.to_string(), download_id);
                let mut guard = self
                    .active_downloads
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                if !guard.contains_key(&dl_key) {
                    if guard.len() >= MAX_ACTIVE_DOWNLOADS {
                        return Err(format!(
                            "too many concurrent active downloads (max {MAX_ACTIVE_DOWNLOADS})"
                        ));
                    }
                    let opened = open_part_download(&self.host_flags.download_dir, raw_name)?;
                    guard.insert(dl_key.clone(), opened);
                }
                let write_res = match guard.get_mut(&dl_key) {
                    Some(entry) => entry.file.write_all(&bytes),
                    None => return Err("active download missing after insertion".to_string()),
                };
                if let Err(err) = write_res {
                    if let Some(aborted) = guard.remove(&dl_key) {
                        drop(aborted.file);
                        if let Err(rm_err) = fs::remove_file(&aborted.temp_path) {
                            eprintln!(
                                "[iwr-desktop] failed removing partial download {}: {rm_err}",
                                aborted.temp_path.display()
                            );
                        }
                    }
                    return Err(format!("failed writing download chunk: {err}"));
                }
                Ok(json!({ "written": bytes.len() }))
            }
            "files.finishDownload" => {
                let download_id = params
                    .get("downloadId")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "missing downloadId".to_string())?;
                let fallback_name = params
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("download.bin");

                let dl_key = (webview_id.to_string(), download_id.to_string());
                let removed = self
                    .active_downloads
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&dl_key);

                let final_path = match removed {
                    Some(active) => finalize_part_download(
                        &self.host_flags.download_dir,
                        active,
                        &self.download_finalize_lock,
                    )?,
                    None => save_complete_download(
                        &self.host_flags.download_dir,
                        fallback_name,
                        &[],
                        &self.download_finalize_lock,
                    )?,
                };
                Ok(json!({ "path": final_path }))
            }
            "files.abortDownload" => {
                if let Some(download_id) = params.get("downloadId").and_then(Value::as_str) {
                    let dl_key = (webview_id.to_string(), download_id.to_string());
                    let removed = self
                        .active_downloads
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&dl_key);
                    if let Some(active) = removed {
                        drop(active.file);
                        let _ = fs::remove_file(&active.temp_path);
                    }
                }
                Ok(json!({ "ok": true }))
            }
            "files.revealDownload" => {
                let raw_path = params
                    .get("path")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "missing path".to_string())?;
                let (_, canon_target) =
                    resolve_existing_sandboxed_path(&self.host_flags.download_dir, Some(raw_path))?;
                reveal_in_file_manager(&canon_target);
                Ok(json!({ "ok": true }))
            }
            "perform_edit_action" => {
                let action_str = params
                    .get("action")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "missing action parameter".to_string())?;
                let action = EditMenuAction::parse(action_str)
                    .ok_or_else(|| format!("unknown edit action: {action_str}"))?;
                self.emit_ui_cmd(DesktopUiCmd::PerformEditAction(action));
                Ok(json!({ "ok": true }))
            }
            "check_for_updates" | "updater.check" => {
                let res = self.run_updater_async(crate::updater::check_for_updates())??;
                serde_json::to_value(res).map_err(|e| e.to_string())
            }
            "install_update" | "updater.install" => {
                let relaunch = params
                    .get("relaunch")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                let _install_guard = self
                    .update_install_lock
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                let data_dir = self.data_dir().to_path_buf();
                let outcome = match self
                    .run_updater_async(async move { crate::updater::install_update(&data_dir, relaunch).await })?
                {
                    Ok(res) => {
                        if res.relaunching == Some(true) {
                            let weak = Arc::downgrade(self);
                            self.rt_handle.spawn(async move {
                                tokio::time::sleep(Duration::from_millis(150)).await;
                                if let Some(router) = weak.upgrade() {
                                    router.emit_ui_cmd(DesktopUiCmd::QuitApp);
                                }
                            });
                        }
                        res
                    }
                    Err(err) => crate::updater::UpdateInstallResult {
                        ok: false,
                        installed_version: None,
                        relaunching: Some(false),
                        error: Some(err),
                    },
                };
                serde_json::to_value(outcome).map_err(|e| e.to_string())
            }

            other => Err(format!("unknown IPC method: {other}")),
        }
    }

    pub fn reject_if_pending(&self, session_id: &str) {
        let had = {
            let mut guard = self
                .pending_approvals
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            guard.remove(session_id).is_some()
        };
        if had {
            if let Some(host) = self.current_host() {
                host.respond_approval(session_id, false);
            }
        }
    }

    pub fn discard_pending_viewer(&self, session_id: &str) {
        if let Some(mut vp) = self
            .pending_viewers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(session_id)
        {
            if let Some(mut pw) = vp.password.take() {
                // SAFETY: Overwriting UTF-8 bytes with ASCII NUL preserves valid UTF-8 before clearing.
                unsafe {
                    pw.as_bytes_mut().fill(0);
                }
                pw.clear();
            }
        }
    }

    /// Pause periodic background LAN active scanning while at least one remote
    /// viewer session window is open, resuming cleanly once all viewer windows close.
    pub fn set_active_viewer_sessions(&self, count: usize) {
        self.lan.set_background_scan_paused(count > 0);
    }

    fn sync_outbound_targets_to_host(&self, host: &HostRuntime) {
        let targets: Vec<String> = {
            let guard = self
                .active_outbound_viewers
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            guard
                .values()
                .filter(|r| r.mode.is_desktop_screen())
                .map(|r| r.target_fingerprint.clone())
                .collect()
        };
        host.set_outbound_targets(targets);
    }

    fn sync_outbound_targets(&self) {
        if let Some(host) = self.current_host() {
            self.sync_outbound_targets_to_host(&host);
        }
    }

    pub fn clear_outbound_viewer_for_webview(&self, webview_id: &str) {
        let removed = self
            .active_outbound_viewers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(webview_id)
            .is_some();
        if removed {
            self.sync_outbound_targets();
        }
    }

    pub fn abort_downloads_for_webview(&self, webview_id: &str) {
        let aborted: Vec<ActiveDownloadFile> = {
            let mut guard = self
                .active_downloads
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let matching_keys: Vec<(String, String)> = guard
                .keys()
                .filter(|(wv, _)| wv == webview_id)
                .cloned()
                .collect();
            matching_keys
                .into_iter()
                .filter_map(|key| guard.remove(&key))
                .collect()
        };
        for item in aborted {
            drop(item.file);
            let _ = fs::remove_file(&item.temp_path);
        }
    }

    fn run_updater_async<T: Send + 'static>(
        &self,
        fut: impl std::future::Future<Output = T> + Send + 'static,
    ) -> Result<T, String> {
        let handle = self.rt_handle.clone();
        std::thread::spawn(move || handle.block_on(fut))
            .join()
            .map_err(|_| "updater background worker panicked".to_string())
    }

    pub fn data_dir(&self) -> &Path {
        self.store.data_dir()
    }

    pub fn listen_status(&self) -> HostListenStatus {
        let mut status = self
            .listen_status
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let settings = self.store.get_settings();
        let relay_ep = resolve_host_relay_endpoint(&settings, &self.fingerprint);
        status.relay_url = relay_ep.clone();
        if status.listening {
            if let Some(host) = self.current_host() {
                status.addrs = host.local_addrs();
            }
            if let Some(ep) = relay_ep {
                if !status.addrs.contains(&ep) {
                    status.addrs.push(ep);
                }
            }
        }
        status
    }

    pub fn build_share_connect_link(
        &self,
        scheme: iwr_protocol::LinkScheme,
        include_password: bool,
    ) -> Result<String, String> {
        let status = self.listen_status();
        let mut direct_addrs: Vec<String> = status
            .addrs
            .iter()
            .filter(|a| !iwr_protocol::has_ws_scheme(a))
            .cloned()
            .collect();
        if direct_addrs.is_empty() {
            let port = if status.port > 0 {
                status.port
            } else {
                self.store.get_settings().listen_port
            };
            direct_addrs.push(format!("127.0.0.1:{port}"));
        }
        let primary = direct_addrs.remove(0);
        let password = if include_password {
            let pw = self.temp_password();
            (!pw.trim().is_empty()).then_some(pw)
        } else {
            None
        };
        let data = ConnectLinkData {
            addr: primary,
            alt_addrs: direct_addrs,
            relay: status.relay_url,
            fingerprint: Some(self.fingerprint.clone()),
            password,
            mode: Some(SessionMode::Control),
            virtual_display: Some(VirtualDisplayPreset::Auto),
            privacy: None,
        };
        iwr_protocol::try_build_connect_link(&data, scheme).map_err(|e| e.to_string())
    }

    pub fn has_active_connected_sessions(&self) -> bool {
        self.current_host()
            .map(|h| h.list_sessions().iter().any(|s| s.state == "connected"))
            .unwrap_or(false)
    }

    pub fn temp_password(&self) -> String {
        self.current_host()
            .map(|h| h.get_passwords().temp)
            .unwrap_or_default()
    }

    pub fn client_id(&self) -> String {
        self.store.client_id()
    }

    pub fn fingerprint(&self) -> String {
        self.fingerprint.clone()
    }

    pub fn device_name(&self) -> String {
        self.store.get_settings().device_name
    }

    pub fn theme_setting(&self) -> crate::store::ThemeSetting {
        self.store.get_settings().theme
    }

    pub fn close_behavior(&self) -> crate::store::CloseBehavior {
        self.store.get_settings().close_behavior
    }

    pub fn set_initial_deep_link(&self, link: ConnectLinkData) {
        let mut guard = self
            .initial_deep_link
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *guard = Some(link);
    }

    pub fn deliver_deep_link(&self, link: ConnectLinkData) {
        if let Ok(val) = serde_json::to_value(&link) {
            self.emit_event("app:deep-link", val);
        }
    }

    pub fn shutdown(&self) {
        if self.shutdown_once.swap(true, Ordering::SeqCst) {
            return;
        }
        let _ = self.shutdown_tx.send(true);
        self.lan.shutdown();

        let active_host = {
            let _reconfig_guard = self.reconfig_lock.lock().unwrap_or_else(|e| e.into_inner());
            let mut guard = self.host.write().unwrap_or_else(|e| e.into_inner());
            guard.take()
        };
        if let Some(host) = active_host {
            host.shutdown();
        }
        self.active_outbound_viewers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.privacy_curtain_active.store(false, Ordering::Release);
        self.last_connected_sessions.store(0, Ordering::Release);

        // Clean up any incomplete chunked downloads
        let incomplete: Vec<ActiveDownloadFile> = {
            let mut guard = self
                .active_downloads
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            guard.drain().map(|(_, v)| v).collect()
        };
        for item in incomplete {
            drop(item.file);
            let _ = fs::remove_file(&item.temp_path);
        }
    }
}

impl Drop for IpcRouter {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn resolve_host_relay_endpoint(settings: &Settings, fingerprint: &str) -> Option<String> {
    settings
        .relay_url
        .as_deref()
        .and_then(|base| iwr_protocol::build_relay_connect_endpoint(base, fingerprint))
}

fn start_host_instance(
    identity: &IdentityKeypair,
    fingerprint: &str,
    settings: &Settings,
    permanent_password: Option<&str>,
    bind_port: u16,
    flags: &HostFlags,
) -> (Option<Arc<HostRuntime>>, HostListenStatus) {
    let relay_ep = resolve_host_relay_endpoint(settings, fingerprint);
    let cfg = HostServerConfig {
        bind_addr: SocketAddr::from(([0, 0, 0, 0], bind_port)),
        identity: identity.clone(),
        device_name: settings.device_name.clone(),
        allow_incoming: settings.allow_incoming,
        lan_discovery: settings.lan_discovery,
        accept_password: settings.accept_methods.password,
        accept_approve: settings.accept_methods.approve,
        default_permissions: settings.default_permissions,
        quality: settings.quality.clone(),
        share_audio: settings.share_audio,
        clipboard_sync: settings.clipboard_sync,
        temp_password_policy: settings.temp_password_policy,
        auto_accept: flags.auto_accept,
        fake_vdd: flags.fake_vdd,
        fake_windows: flags.fake_windows,
        fake_capture: flags.fake_capture,
        fake_input_log: flags.fake_input_log.clone(),
        download_dir: flags.download_dir.clone(),
        sandbox_files: false,
        snug_state_path: None,
        fake_snug_companion: false,
        privacy_curtain: settings.privacy_curtain,
        privacy_curtain_policy: Some(settings.privacy_curtain_policy),
        resume_window: iwr_host::resume::DEFAULT_RESUME_WINDOW,
        drop_auto_lock_grace: iwr_host::DEFAULT_DROP_AUTO_LOCK_GRACE,
        auto_lock_on_disconnect: settings.auto_lock_on_disconnect,
        allow_remote_unlock: settings.allow_remote_unlock,
        relay_url: settings.relay_url.clone(),
        relay_token: settings.relay_token.clone(),
        diag_log_path: Some(flags.diag_log_path.clone()),
    };

    match HostRuntime::start(cfg) {
        Ok(host) => {
            if let Some(pw) = permanent_password {
                let _ = host.set_permanent_password(Some(pw));
            }
            let bound_port = host.bound_port();
            let mut addrs = host.local_addrs();
            if let Some(ref ep) = relay_ep {
                if !addrs.contains(ep) {
                    addrs.push(ep.clone());
                }
            }
            let status = HostListenStatus {
                listening: true,
                port: bound_port,
                addrs,
                fingerprint: fingerprint.to_string(),
                relay_url: relay_ep,
                error: None,
            };
            (Some(host), status)
        }
        Err(err) => {
            let status = HostListenStatus {
                listening: false,
                port: bind_port,
                addrs: Vec::new(),
                fingerprint: fingerprint.to_string(),
                relay_url: relay_ep,
                error: Some(format!("port {bind_port} unavailable: {err}")),
            };
            (None, status)
        }
    }
}

fn default_unavailable_vd_status() -> iwr_host::VirtualDisplayStatus {
    iwr_host::VirtualDisplayStatus {
        supported: false,
        driver: iwr_protocol::VirtualDisplayDriver::None,
        max_displays: 0,
        displays: Vec::new(),
        privacy_curtain: false,
        privacy_curtain_enabled: false,
        privacy_curtain_supported: false,
        privacy_curtain_policy: PrivacyCurtainPolicy::Off,
    }
}

#[cfg_attr(not(windows), allow(dead_code))]
fn detect_winget_available() -> bool {
    #[cfg(windows)]
    {
        static WINGET_AVAILABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *WINGET_AVAILABLE.get_or_init(|| {
            if let Some(local_app_data) = std::env::var_os("LOCALAPPDATA") {
                let winget_exe = PathBuf::from(local_app_data)
                    .join("Microsoft")
                    .join("WindowsApps")
                    .join("winget.exe");
                if winget_exe.exists() {
                    return true;
                }
            }
            use std::os::windows::process::CommandExt;
            use std::process::{Command, Stdio};
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            Command::new("where.exe")
                .arg("winget.exe")
                .creation_flags(CREATE_NO_WINDOW)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|s| s.success())
        })
    }
    #[cfg(not(windows))]
    {
        false
    }
}

#[cfg(windows)]
fn launch_elevated_winget_install(pkg_id: &str) -> Value {
    use std::mem::{size_of, zeroed};
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_CANCELLED};
    use windows_sys::Win32::UI::Shell::{ShellExecuteExW, SHELLEXECUTEINFOW};

    let cmd_path = std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .map(|root| root.join("System32").join("cmd.exe"))
        .filter(|p| p.exists())
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows\System32\cmd.exe"));

    let to_wide = |s: &str| -> Vec<u16> { s.encode_utf16().chain(std::iter::once(0)).collect() };
    let verb_w = to_wide("runas");
    let file_w = to_wide(&cmd_path.to_string_lossy());
    let params_str = format!(
        "/c winget install -e --id {pkg_id} --accept-package-agreements --accept-source-agreements & echo. & pause"
    );
    let params_w = to_wide(&params_str);

    // SAFETY: `sei` is zero-initialized with `cbSize` set and references live NUL-terminated UTF-16 buffers.
    unsafe {
        let mut sei: SHELLEXECUTEINFOW = zeroed();
        sei.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
        sei.lpVerb = verb_w.as_ptr();
        sei.lpFile = file_w.as_ptr();
        sei.lpParameters = params_w.as_ptr();
        sei.nShow = 1;
        let ok = ShellExecuteExW(&mut sei);
        if !sei.hProcess.is_null() && (sei.hProcess as isize) != -1 {
            let _ = CloseHandle(sei.hProcess);
        }
        if ok != 0 {
            json!({ "ok": true, "launched": true })
        } else if GetLastError() == ERROR_CANCELLED {
            json!({ "ok": false, "launched": false, "error": "canceled" })
        } else {
            json!({ "ok": false, "launched": false, "error": "launch_failed" })
        }
    }
}

#[cfg(target_os = "linux")]
fn detect_linux_display_env() -> &'static str {
    let has_wayland = std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty());
    let has_x11 = std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty());
    match (has_wayland, has_x11) {
        (true, true) => "xwayland",
        (false, true) => "x11",
        (true, false) => "wayland",
        (false, false) => "headless",
    }
}

fn serialize_vd_status_with_snug_flags(
    mut status: iwr_host::VirtualDisplayStatus,
    snug_installed: bool,
    snug_running: bool,
    is_macos: bool,
) -> Result<Value, String> {
    if is_macos
        && snug_installed
        && (!status.supported || status.driver == iwr_protocol::VirtualDisplayDriver::None)
    {
        status.supported = true;
        status.driver = iwr_protocol::VirtualDisplayDriver::Companion;
    }
    let mut val = serde_json::to_value(status).map_err(|e| e.to_string())?;
    if let Some(obj) = val.as_object_mut() {
        obj.insert("snugInstalled".to_string(), Value::Bool(snug_installed));
        obj.insert("snugRunning".to_string(), Value::Bool(snug_running));
    }
    Ok(val)
}

fn serialize_vd_status_with_snug(status: iwr_host::VirtualDisplayStatus) -> Result<Value, String> {
    serialize_vd_status_with_snug_flags(
        status,
        iwr_host::snug_bridge::is_snug_installed(),
        iwr_host::snug_bridge::is_snug_running(),
        cfg!(target_os = "macos"),
    )
}

fn sync_lan_scan_context_to_handle(lan: &LanDiscoveryHandle, store: &DesktopStore) {
    let settings = store.get_settings();
    let mut ports = vec![iwr_protocol::DEFAULT_DIRECT_PORT];
    if settings.listen_port >= 1024 && !ports.contains(&settings.listen_port) {
        ports.push(settings.listen_port);
    }
    lan.set_direct_scan_ports(ports);

    let mut hints = Vec::new();
    let mut push_hint = |raw: &str| {
        if let Some(norm) =
            iwr_protocol::normalize_host_addr(raw, iwr_protocol::DEFAULT_DIRECT_PORT)
        {
            if let Ok(sa) = norm.parse::<SocketAddr>() {
                if !hints.contains(&sa) {
                    hints.push(sa);
                }
            }
        }
    };

    for entry in store.list_recents() {
        push_hint(&entry.addr);
        if let Some(ref alts) = entry.alt_addrs {
            for alt in alts {
                push_hint(alt);
            }
        }
    }
    for entry in store.list_address_book() {
        push_hint(&entry.addr);
        if let Some(ref alts) = entry.alt_addrs {
            for alt in alts {
                push_hint(alt);
            }
        }
    }

    lan.set_scan_hints(hints);
}

fn build_beacon_if_active(
    fingerprint: &str,
    settings: &Settings,
    status: &HostListenStatus,
    fake_capture: bool,
) -> Option<BeaconIdentity> {
    if settings.lan_discovery && settings.allow_incoming && status.listening && status.port > 0 {
        let mac = if fake_capture {
            None
        } else {
            iwr_lan::cached_primary_mac_addr()
        };
        Some(
            BeaconIdentity::new(
                fingerprint.to_string(),
                settings.device_name.clone(),
                Platform::current(),
                status.port,
                Vec::new(),
            )
            .with_mac(mac),
        )
    } else {
        None
    }
}

fn strip_win32_verbatim_prefix(path: &Path) -> String {
    let raw = path.to_string_lossy();
    if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        raw.into_owned()
    }
}

fn open_part_download(download_dir: &Path, raw_name: &str) -> Result<ActiveDownloadFile, String> {
    fs::create_dir_all(download_dir)
        .map_err(|e| format!("failed creating download directory: {e}"))?;
    let safe_name = sanitize_file_name(raw_name);
    let seq = DOWNLOAD_PART_SEQ.fetch_add(1, Ordering::Relaxed);
    let part_stem = truncate_utf8_bytes(&safe_name, 180);
    let temp_path = download_dir.join(format!(".{part_stem}.{}.{seq}.part", std::process::id()));
    let file =
        File::create(&temp_path).map_err(|e| format!("failed creating temp download file: {e}"))?;
    Ok(ActiveDownloadFile {
        safe_name,
        temp_path,
        file,
    })
}

fn unique_download_dest(download_dir: &Path, safe_name: &str) -> Result<PathBuf, String> {
    fs::create_dir_all(download_dir)
        .map_err(|e| format!("failed creating download directory: {e}"))?;
    let direct = download_dir.join(safe_name);
    if !direct.exists() {
        return Ok(direct);
    }

    let p = Path::new(safe_name);
    let stem = p
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "download".to_string());
    let ext = p.extension().map(|e| e.to_string_lossy().into_owned());

    for i in 1..=9999u32 {
        let candidate_name = match ext {
            Some(ref e) if !e.is_empty() => format!("{stem} ({i}).{e}"),
            _ => format!("{stem} ({i})"),
        };
        let candidate = download_dir.join(candidate_name);
        if !candidate.exists() {
            return Ok(candidate);
        }
    }
    Err("too many duplicate download filenames".to_string())
}

fn finalize_part_download(
    download_dir: &Path,
    mut active: ActiveDownloadFile,
    finalize_lock: &Mutex<()>,
) -> Result<String, String> {
    let temp_path = active.temp_path.clone();
    if let Err(err) = active.file.flush() {
        drop(active.file);
        if let Err(rm_err) = fs::remove_file(&temp_path) {
            eprintln!(
                "[iwr-desktop] failed removing partial download {} after flush error: {rm_err}",
                temp_path.display()
            );
        }
        return Err(format!("failed flushing download: {err}"));
    }
    if let Err(err) = active.file.sync_all() {
        eprintln!(
            "[iwr-desktop] sync_all warning for {}: {err}",
            temp_path.display()
        );
    }
    drop(active.file);

    let _fin_guard = finalize_lock.lock().unwrap_or_else(|e| e.into_inner());
    let dest = match unique_download_dest(download_dir, &active.safe_name) {
        Ok(d) => d,
        Err(err) => {
            let _ = fs::remove_file(&temp_path);
            return Err(err);
        }
    };
    if let Err(err) = fs::rename(&temp_path, &dest) {
        let _ = fs::remove_file(&temp_path);
        return Err(format!("failed finalizing download: {err}"));
    }
    Ok(strip_win32_verbatim_prefix(&dest))
}

fn save_complete_download(
    download_dir: &Path,
    raw_name: &str,
    bytes: &[u8],
    finalize_lock: &Mutex<()>,
) -> Result<String, String> {
    let mut active = open_part_download(download_dir, raw_name)?;
    if let Err(err) = active
        .file
        .write_all(bytes)
        .and_then(|_| active.file.sync_all())
    {
        drop(active.file);
        let _ = fs::remove_file(&active.temp_path);
        return Err(format!("failed writing download file: {err}"));
    }
    drop(active.file);

    let _fin_guard = finalize_lock.lock().unwrap_or_else(|e| e.into_inner());
    let dest = unique_download_dest(download_dir, &active.safe_name)?;
    fs::rename(&active.temp_path, &dest).map_err(|e| {
        let _ = fs::remove_file(&active.temp_path);
        format!("failed finalizing download file: {e}")
    })?;
    Ok(strip_win32_verbatim_prefix(&dest))
}

fn open_external_url(raw_url: &str) -> Result<(), String> {
    let parsed = Url::parse(raw_url.trim()).map_err(|_| "invalid external URL".to_string())?;
    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return Err("only http and https URLs are permitted".to_string());
    }

    #[cfg(target_os = "windows")]
    {
        use std::ptr::null;
        use windows_sys::Win32::UI::Shell::ShellExecuteW;
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

        let op: Vec<u16> = "open\0".encode_utf16().collect();
        let mut target: Vec<u16> = parsed.as_str().encode_utf16().collect();
        target.push(0);
        unsafe {
            let _ = ShellExecuteW(
                core::ptr::null_mut(),
                op.as_ptr(),
                target.as_ptr(),
                null(),
                null(),
                SW_SHOWNORMAL,
            );
        }
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open")
            .arg(parsed.as_str())
            .spawn();
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let _ = std::process::Command::new("xdg-open")
            .arg(parsed.as_str())
            .spawn();
    }
    Ok(())
}

#[cfg(target_os = "windows")]
fn try_reveal_via_shell_api(clean_path: &str) -> bool {
    use core::ffi::c_void;
    use std::ptr::{null, null_mut};
    use std::sync::OnceLock;
    use windows_sys::Win32::System::LibraryLoader::{
        GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
    };

    type CoInitializeExFn = unsafe extern "system" fn(*const c_void, u32) -> i32;
    type CoUninitializeFn = unsafe extern "system" fn();
    type CoTaskMemFreeFn = unsafe extern "system" fn(*const c_void);
    type ShParseDisplayNameFn =
        unsafe extern "system" fn(*const u16, *mut c_void, *mut *mut c_void, u32, *mut u32) -> i32;
    type ShOpenFolderAndSelectItemsFn =
        unsafe extern "system" fn(*const c_void, u32, *const *const c_void, u32) -> i32;

    struct ShellRevealApi {
        co_initialize_ex: CoInitializeExFn,
        co_uninitialize: CoUninitializeFn,
        co_task_mem_free: CoTaskMemFreeFn,
        sh_parse_display_name: ShParseDisplayNameFn,
        sh_open_folder_and_select_items: ShOpenFolderAndSelectItemsFn,
    }

    static API: OnceLock<Option<ShellRevealApi>> = OnceLock::new();
    let Some(api) = API
        .get_or_init(|| unsafe {
            let ole32_name: Vec<u16> = "ole32.dll\0".encode_utf16().collect();
            let shell32_name: Vec<u16> = "shell32.dll\0".encode_utf16().collect();
            let ole32 = LoadLibraryExW(
                ole32_name.as_ptr(),
                null_mut(),
                LOAD_LIBRARY_SEARCH_SYSTEM32,
            );
            let shell32 = LoadLibraryExW(
                shell32_name.as_ptr(),
                null_mut(),
                LOAD_LIBRARY_SEARCH_SYSTEM32,
            );
            if ole32.is_null() || shell32.is_null() {
                return None;
            }
            let co_init = GetProcAddress(ole32, c"CoInitializeEx".as_ptr().cast::<u8>())?;
            let co_uninit = GetProcAddress(ole32, c"CoUninitialize".as_ptr().cast::<u8>())?;
            let co_free = GetProcAddress(ole32, c"CoTaskMemFree".as_ptr().cast::<u8>())?;
            let sh_parse = GetProcAddress(shell32, c"SHParseDisplayName".as_ptr().cast::<u8>())?;
            let sh_open =
                GetProcAddress(shell32, c"SHOpenFolderAndSelectItems".as_ptr().cast::<u8>())?;
            Some(ShellRevealApi {
                co_initialize_ex: core::mem::transmute::<
                    unsafe extern "system" fn() -> isize,
                    CoInitializeExFn,
                >(co_init),
                co_uninitialize: core::mem::transmute::<
                    unsafe extern "system" fn() -> isize,
                    CoUninitializeFn,
                >(co_uninit),
                co_task_mem_free: core::mem::transmute::<
                    unsafe extern "system" fn() -> isize,
                    CoTaskMemFreeFn,
                >(co_free),
                sh_parse_display_name: core::mem::transmute::<
                    unsafe extern "system" fn() -> isize,
                    ShParseDisplayNameFn,
                >(sh_parse),
                sh_open_folder_and_select_items: core::mem::transmute::<
                    unsafe extern "system" fn() -> isize,
                    ShOpenFolderAndSelectItemsFn,
                >(sh_open),
            })
        })
        .as_ref()
    else {
        return false;
    };

    const COINIT_APARTMENTTHREADED: u32 = 0x2;
    const COINIT_DISABLE_OLE1DDE: u32 = 0x4;
    const RPC_E_CHANGED_MODE: i32 = -2147417850i32; // 0x80010106

    let mut path_w: Vec<u16> = clean_path.encode_utf16().collect();
    path_w.push(0);

    unsafe {
        let co_hr =
            (api.co_initialize_ex)(null(), COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        let should_uninit = co_hr >= 0;
        if !should_uninit && co_hr != RPC_E_CHANGED_MODE {
            return false;
        }

        let mut pidl: *mut c_void = null_mut();
        let parse_hr =
            (api.sh_parse_display_name)(path_w.as_ptr(), null_mut(), &mut pidl, 0, null_mut());
        let ok = if parse_hr >= 0 && !pidl.is_null() {
            let open_hr = (api.sh_open_folder_and_select_items)(pidl, 0, null(), 0);
            (api.co_task_mem_free)(pidl);
            open_hr >= 0
        } else {
            false
        };

        if should_uninit {
            (api.co_uninitialize)();
        }
        ok
    }
}

fn reveal_in_file_manager(canon_target: &Path) {
    #[cfg(target_os = "windows")]
    {
        use std::ptr::null;
        use windows_sys::Win32::UI::Shell::ShellExecuteW;
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

        let clean = strip_win32_verbatim_prefix(canon_target);
        if try_reveal_via_shell_api(&clean) {
            return;
        }
        let op: Vec<u16> = "open\0".encode_utf16().collect();
        let exe: Vec<u16> = "explorer.exe\0".encode_utf16().collect();
        let mut args: Vec<u16> = format!("/select,\"{clean}\"").encode_utf16().collect();
        args.push(0);
        unsafe {
            let _ = ShellExecuteW(
                core::ptr::null_mut(),
                op.as_ptr(),
                exe.as_ptr(),
                args.as_ptr(),
                null(),
                SW_SHOWNORMAL,
            );
        }
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open")
            .arg("-R")
            .arg(canon_target)
            .spawn();
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        if let Some(parent) = canon_target.parent() {
            let _ = std::process::Command::new("xdg-open").arg(parent).spawn();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicU64, Ordering};

    use iwr_protocol::encode_base64;

    static IPC_TEST_SEQ: AtomicU64 = AtomicU64::new(1);

    fn temp_ipc_dir(tag: &str) -> PathBuf {
        let seq = IPC_TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "iwr-desktop-ipc-test-{tag}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    fn pick_free_port() -> u16 {
        TcpListener::bind("127.0.0.1:0")
            .expect("bind ephemeral port")
            .local_addr()
            .expect("local_addr")
            .port()
    }

    #[tokio::test]
    async fn ipc_dispatches_settings_lan_host_library_files_and_window_rpcs() {
        let dir = temp_ipc_dir("full");
        let dl_dir = dir.join("downloads");
        let port1 = pick_free_port();
        let port2 = pick_free_port();

        let events: Arc<Mutex<Vec<IpcEventEnvelope>>> = Arc::new(Mutex::new(Vec::new()));
        let ui_cmds: Arc<Mutex<Vec<DesktopUiCmd>>> = Arc::new(Mutex::new(Vec::new()));

        let ev_clone = events.clone();
        let ui_clone = ui_cmds.clone();

        let router = IpcRouter::start(
            IpcRouterConfig {
                data_dir: dir.clone(),
                port_override: Some(port1),
                lan_bind_port: 0,
                download_dir: dl_dir.clone(),
                initial_deep_link: Some(ConnectLinkData {
                    addr: "192.168.1.77:21120".to_string(),
                    fingerprint: Some("abcdef0123456789".to_string()),
                    ..Default::default()
                }),
                auto_accept: false,
                fake_vdd: true,
                fake_windows: true,
                fake_capture: true,
                fake_input_log: None,
                fake_clipboard: true,
                manage_os_autostart: false,
            },
            Some(Arc::new(move |ev| {
                ev_clone.lock().unwrap().push(ev);
            })),
            Some(Arc::new(move |cmd| {
                ui_clone.lock().unwrap().push(cmd);
            })),
        )
        .expect("start IpcRouter");

        let call = |id: u64, method: &str, params: Value| -> IpcResponse {
            let raw = serde_json::to_string(&json!({
                "id": id,
                "method": method,
                "params": params,
            }))
            .unwrap();
            router.handle_rpc_json("main", &raw)
        };

        // 1. settings.get & settings.update (including live port change!)
        let s_get = call(1, "settings.get", json!({}));
        assert!(s_get.ok);
        let st1 = call(2, "host.listenStatus", json!({}));
        assert_eq!(st1.result.as_ref().unwrap()["port"], json!(port1));
        assert_eq!(st1.result.as_ref().unwrap()["listening"], json!(true));

        let s_upd = call(
            3,
            "settings.update",
            json!({
                "deviceName": "IPC-Rig",
                "lanDiscovery": false,
                "listenPort": port2,
            }),
        );
        assert!(s_upd.ok, "settings.update failed: {:?}", s_upd.error);
        assert_eq!(s_upd.result.as_ref().unwrap()["deviceName"], "IPC-Rig");
        assert_eq!(s_upd.result.as_ref().unwrap()["listenPort"], port2);
        assert_eq!(router.listen_status().port, port2);
        assert!(router.listen_status().listening);

        // 2. lan.list & lan.probe
        let lan_list = call(4, "lan.list", json!({}));
        assert!(lan_list.ok);
        assert!(lan_list.result.unwrap().is_array());
        assert!(call(5, "lan.probe", json!({})).ok);

        // 3. host.passwords / refresh / setPermanent / sessions / disconnect / vdStatus / vdCreate / vdRemove / privacySet
        let pw1 = call(6, "host.passwords", json!({}));
        assert!(pw1.ok);
        let old_temp = pw1.result.as_ref().unwrap()["temp"]
            .as_str()
            .unwrap()
            .to_string();
        assert_eq!(old_temp.len(), 6);

        let pw_ref = call(7, "host.refresh", json!({}));
        assert!(pw_ref.ok);
        assert_eq!(pw_ref.result.as_ref().unwrap().as_str().unwrap().len(), 6);

        let bad_perm = call(8, "host.setPermanent", json!({ "password": "123" }));
        assert!(!bad_perm.ok);

        let ok_perm = call(9, "host.setPermanent", json!({ "password": "strong-perm" }));
        assert!(ok_perm.ok);
        assert_eq!(
            call(10, "settings.get", json!({})).result.unwrap()["permanentPasswordSet"],
            json!(true)
        );

        let sessions = call(11, "host.sessions", json!({}));
        assert!(sessions.ok);
        assert_eq!(sessions.result.unwrap(), json!([]));
        assert!(call(12, "host.disconnect", json!({ "sessionId": "none" })).ok);

        let vd_st = call(13, "host.vdStatus", json!({}));
        assert!(vd_st.ok);
        assert_eq!(vd_st.result.as_ref().unwrap()["supported"], json!(true));
        assert!(vd_st.result.as_ref().unwrap()["snugInstalled"].is_boolean());
        assert!(vd_st.result.as_ref().unwrap()["snugRunning"].is_boolean());

        let vd_st2 = call(130, "host.getVirtualDisplayState", json!({}));
        assert!(vd_st2.ok);
        assert_eq!(vd_st2.result.as_ref().unwrap()["supported"], json!(true));
        assert!(vd_st2.result.as_ref().unwrap()["snugInstalled"].is_boolean());

        let os_perms = call(131, "host.osPermissions", json!({}));
        assert!(os_perms.ok);
        assert!(matches!(
            os_perms.result.as_ref().unwrap()["screen"].as_str(),
            Some("granted" | "denied")
        ));
        assert!(matches!(
            os_perms.result.as_ref().unwrap()["accessibility"].as_str(),
            Some("granted" | "denied")
        ));

        let vd_created = call(14, "host.vdCreate", json!({ "preset": "desktop" }));
        assert!(vd_created.ok);
        let vd_id = vd_created.result.as_ref().unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(call(15, "host.vdRemove", json!({ "displayId": vd_id })).ok);

        let priv_res = call(16, "host.privacySet", json!({ "enabled": true }));
        assert!(priv_res.ok);
        assert_eq!(priv_res.result.unwrap(), json!(true));

        // 4. library.*
        assert!(
            call(
                17,
                "library.setSavedPassword",
                json!({ "key": "peer-x", "password": "saved-123" })
            )
            .ok
        );
        assert_eq!(
            call(18, "library.getSavedPassword", json!({ "key": "peer-x" }))
                .result
                .unwrap(),
            json!("saved-123")
        );

        assert!(
            call(
                19,
                "library.addRecent",
                json!({
                    "addr": "192.168.1.20:21120",
                    "name": "Lab-PC",
                    "platform": "windows",
                    "lastConnected": 1700000100000u64
                })
            )
            .ok
        );
        assert_eq!(
            call(20, "library.listRecents", json!({}))
                .result
                .unwrap()
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert!(
            call(
                21,
                "library.removeRecent",
                json!({ "key": "192.168.1.20:21120" })
            )
            .ok
        );
        assert_eq!(
            call(22, "library.listRecents", json!({}))
                .result
                .unwrap()
                .as_array()
                .unwrap()
                .len(),
            0
        );

        assert!(
            call(
                23,
                "library.upsertAddressBook",
                json!({
                    "id": "ab-1",
                    "addr": "10.10.0.5:21120",
                    "alias": "Server",
                    "platform": "linux"
                })
            )
            .ok
        );
        assert_eq!(
            call(24, "library.listAddressBook", json!({}))
                .result
                .unwrap()
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert!(call(25, "library.removeAddressBook", json!({ "id": "ab-1" })).ok);

        // 5. files.saveDownload & chunked download
        let single_dl = call(
            26,
            "files.saveDownload",
            json!({
                "name": "../hello.txt",
                "dataBase64": encode_base64(b"hello world")
            }),
        );
        assert!(single_dl.ok);
        let saved_path =
            PathBuf::from(single_dl.result.as_ref().unwrap()["path"].as_str().unwrap());
        assert_eq!(fs::read(&saved_path).unwrap(), b"hello world");

        assert!(
            call(
                27,
                "files.saveDownloadChunk",
                json!({
                    "downloadId": "dl-1",
                    "name": "chunked.bin",
                    "chunkBase64": encode_base64(&[10, 20, 30])
                })
            )
            .ok
        );
        assert!(
            call(
                28,
                "files.saveDownloadChunk",
                json!({
                    "downloadId": "dl-1",
                    "name": "chunked.bin",
                    "chunkBase64": encode_base64(&[40, 50])
                })
            )
            .ok
        );
        let fin_dl = call(
            29,
            "files.finishDownload",
            json!({ "downloadId": "dl-1", "name": "chunked.bin" }),
        );
        assert!(fin_dl.ok);
        let chunked_path = PathBuf::from(fin_dl.result.as_ref().unwrap()["path"].as_str().unwrap());
        assert_eq!(fs::read(&chunked_path).unwrap(), vec![10, 20, 30, 40, 50]);

        assert!(
            call(
                290,
                "files.saveDownloadChunk",
                json!({
                    "downloadId": "dl-abort",
                    "name": "aborted.bin",
                    "chunkBase64": encode_base64(&[1, 2, 3])
                })
            )
            .ok
        );
        assert!(
            call(
                291,
                "files.abortDownload",
                json!({ "downloadId": "dl-abort" })
            )
            .ok
        );
        let remaining_parts: Vec<String> = fs::read_dir(&dl_dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".part"))
            .collect();
        assert!(remaining_parts.is_empty());

        // Viewer lifecycle round-trip
        assert!(
            call(
                295,
                "viewer.open",
                json!({
                    "sessionId": "view-1",
                    "addr": "192.168.1.50:21120",
                    "mode": "control"
                })
            )
            .ok
        );
        let vp1 = call(296, "viewer.takeParams", json!({ "sessionId": "view-1" }));
        assert_eq!(vp1.result.as_ref().unwrap()["addr"], "192.168.1.50:21120");
        let vp2 = call(297, "viewer.takeParams", json!({ "sessionId": "view-1" }));
        assert!(vp2.result.is_none() || vp2.result == Some(Value::Null));
        assert!(call(298, "viewer.setFullscreen", json!({ "on": true })).ok);
        assert!(call(299, "viewer.close", json!({})).ok);

        // 6. window.minimize / toggleMaximize / close / drag & consumeInitialDeepLink
        assert!(call(30, "window.minimize", json!({})).ok);
        assert!(call(31, "window.toggleMaximize", json!({})).ok);
        assert!(call(32, "window.drag", json!({})).ok);
        assert!(call(33, "window.close", json!({})).ok);

        let dl1 = call(34, "app.consumeInitialDeepLink", json!({}));
        assert_eq!(dl1.result.as_ref().unwrap()["addr"], "192.168.1.77:21120");
        let dl2 = call(35, "app.consumeInitialDeepLink", json!({}));
        assert!(dl2.result.is_none() || dl2.result == Some(Value::Null));

        let recorded_ui = ui_cmds.lock().unwrap().clone();
        assert!(recorded_ui.contains(&DesktopUiCmd::MinimizeWindow {
            webview_id: "main".to_string()
        }));
        assert!(recorded_ui.contains(&DesktopUiCmd::ToggleMaximizeWindow {
            webview_id: "main".to_string()
        }));
        assert!(recorded_ui.contains(&DesktopUiCmd::DragWindow {
            webview_id: "main".to_string()
        }));
        assert!(recorded_ui.contains(&DesktopUiCmd::CloseWindow {
            webview_id: "main".to_string()
        }));

        let recorded_ev = events.lock().unwrap().clone();
        assert!(recorded_ev.iter().any(|e| e.event == "settings:changed"));
        assert!(recorded_ev.iter().any(|e| e.event == "host:listen-status"));

        router.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn ephemeral_port_zero_override_does_not_overwrite_saved_listen_port() {
        let dir = temp_ipc_dir("ephemeral");
        let router = IpcRouter::start(
            IpcRouterConfig {
                data_dir: dir.clone(),
                port_override: Some(0),
                lan_bind_port: 0,
                download_dir: dir.join("downloads"),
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
        .expect("start ephemeral router");

        let status = router.listen_status();
        assert!(status.listening);
        assert_ne!(status.port, 0);

        let saved_settings =
            router.handle_rpc_json("main", r#"{"id":1,"method":"settings.get","params":{}}"#);
        assert_eq!(saved_settings.result.unwrap()["listenPort"], json!(21120));

        router.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn settings_update_retries_failed_port_and_serializes_with_shutdown() {
        let dir = temp_ipc_dir("retry-port");
        let blocker = TcpListener::bind("0.0.0.0:0").expect("bind blocker");
        let occupied_port = blocker.local_addr().unwrap().port();

        // Pre-populate settings.json with occupied_port so initial bind fails
        {
            let pre_store = DesktopStore::open(&dir).expect("open pre_store");
            pre_store
                .update_settings(SettingsPatch {
                    listen_port: Some(occupied_port),
                    ..Default::default()
                })
                .expect("save occupied port");
        }

        let router = IpcRouter::start(
            IpcRouterConfig {
                data_dir: dir.clone(),
                port_override: None,
                lan_bind_port: 0,
                download_dir: dir.join("downloads"),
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
        .expect("start router despite occupied port");

        assert!(!router.listen_status().listening);
        assert!(router.listen_status().error.is_some());

        // Release blocker and retry the exact same listenPort via settings.update
        drop(blocker);
        let retry_raw = serde_json::to_string(&json!({
            "id": 1,
            "method": "settings.update",
            "params": { "listenPort": occupied_port },
        }))
        .unwrap();
        let retry_res = router.handle_rpc_json("main", &retry_raw);
        assert!(retry_res.ok);
        assert!(router.listen_status().listening);
        assert_eq!(router.listen_status().port, occupied_port);
        assert!(router.listen_status().error.is_none());

        // Verify discard_pending_viewer cleans up unconsumed ViewerParams
        let open_viewer = serde_json::to_string(&json!({
            "id": 2,
            "method": "viewer.open",
            "params": {
                "sessionId": "unconsumed-1",
                "addr": "127.0.0.1:21120",
                "mode": "control"
            }
        }))
        .unwrap();
        assert!(router.handle_rpc_json("main", &open_viewer).ok);
        router.discard_pending_viewer("unconsumed-1");
        let take_after_discard = router.handle_rpc_json(
            "main",
            r#"{"id":3,"method":"viewer.takeParams","params":{"sessionId":"unconsumed-1"}}"#,
        );
        assert!(
            take_after_discard.result.is_none() || take_after_discard.result == Some(Value::Null)
        );

        // Concurrent settings.update + shutdown leaves zero active HostRuntime
        let next_port = pick_free_port();
        let r_upd = router.clone();
        let r_shut = router.clone();
        let t1 = std::thread::spawn(move || {
            let raw = serde_json::to_string(&json!({
                "id": 4,
                "method": "settings.update",
                "params": { "listenPort": next_port },
            }))
            .unwrap();
            let _ = r_upd.handle_rpc_json("main", &raw);
        });
        let t2 = std::thread::spawn(move || {
            r_shut.shutdown();
        });
        t1.join().unwrap();
        t2.join().unwrap();
        assert!(router.current_host().is_none());

        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn abort_downloads_for_webview_deletes_only_closed_viewer_part_files() {
        let dir = temp_ipc_dir("abort-wv-dl");
        let dl_dir = dir.join("downloads");
        let router = IpcRouter::start(
            IpcRouterConfig {
                data_dir: dir.clone(),
                port_override: Some(0),
                lan_bind_port: 0,
                download_dir: dl_dir.clone(),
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

        let save_chunk = |wv: &str, id: u64, dl_id: &str, name: &str, data: &[u8]| {
            let raw = serde_json::to_string(&json!({
                "id": id,
                "method": "files.saveDownloadChunk",
                "params": {
                    "downloadId": dl_id,
                    "name": name,
                    "chunkBase64": encode_base64(data),
                }
            }))
            .unwrap();
            assert!(router.handle_rpc_json(wv, &raw).ok);
        };

        // Same downloadId across two distinct viewer webviews stays strictly isolated
        save_chunk("viewer-sess-a", 1, "shared-dl", "first.bin", &[1, 2, 3]);
        save_chunk("viewer-sess-a", 2, "dl-a2", "second.bin", &[4, 5, 6]);
        save_chunk("viewer-sess-b", 3, "shared-dl", "keep.bin", &[7, 8, 9]);

        let list_parts = || -> Vec<String> {
            let mut names: Vec<String> = fs::read_dir(&dl_dir)
                .unwrap()
                .flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| n.ends_with(".part"))
                .collect();
            names.sort();
            names
        };
        assert_eq!(list_parts().len(), 3);

        // Closing viewer-sess-a removes only its two .part files while preserving viewer-sess-b's
        router.abort_downloads_for_webview("viewer-sess-a");
        let remaining = list_parts();
        assert_eq!(remaining.len(), 1);
        assert!(remaining[0].contains("keep.bin"));

        // viewer-sess-b can still finish its download cleanly even with same downloadId
        let fin_raw = serde_json::to_string(&json!({
            "id": 4,
            "method": "files.finishDownload",
            "params": { "downloadId": "shared-dl", "name": "keep.bin" },
        }))
        .unwrap();
        let fin_res = router.handle_rpc_json("viewer-sess-b", &fin_raw);
        assert!(fin_res.ok);
        let saved_path = PathBuf::from(fin_res.result.unwrap()["path"].as_str().unwrap());
        assert_eq!(fs::read(&saved_path).unwrap(), vec![7, 8, 9]);
        assert!(list_parts().is_empty());

        // Reject settings.update that disables all acceptMethods
        let bad_accept = router.handle_rpc_json(
            "main",
            r#"{"id":9,"method":"settings.update","params":{"acceptMethods":{"password":false,"approve":false}}}"#,
        );
        assert!(!bad_accept.ok);
        let after_bad =
            router.handle_rpc_json("main", r#"{"id":90,"method":"settings.get","params":{}}"#);
        let am = &after_bad.result.unwrap()["acceptMethods"];
        assert!(am["password"].as_bool().unwrap() || am["approve"].as_bool().unwrap());

        // Concurrent settings.update port rebind + host.setPermanent preserves permanent password
        let next_port = pick_free_port();
        let r_rebind = router.clone();
        let r_perm = router.clone();
        let t_rebind = std::thread::spawn(move || {
            let raw = serde_json::to_string(&json!({
                "id": 10,
                "method": "settings.update",
                "params": { "listenPort": next_port },
            }))
            .unwrap();
            assert!(r_rebind.handle_rpc_json("main", &raw).ok);
        });
        let t_perm = std::thread::spawn(move || {
            let raw = serde_json::to_string(&json!({
                "id": 11,
                "method": "host.setPermanent",
                "params": { "password": "perm-password-42" },
            }))
            .unwrap();
            assert!(r_perm.handle_rpc_json("main", &raw).ok);
        });
        t_rebind.join().unwrap();
        t_perm.join().unwrap();

        let pws =
            router.handle_rpc_json("main", r#"{"id":12,"method":"host.passwords","params":{}}"#);
        assert_eq!(pws.result.unwrap()["hasPermanent"], json!(true));

        router.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn ipc_dispatches_tray_control_bar_and_quit_ui_cmds() {
        let dir = temp_ipc_dir("tray-ui-cmds");
        let ui_cmds: Arc<Mutex<Vec<DesktopUiCmd>>> = Arc::new(Mutex::new(Vec::new()));
        let ui_clone = ui_cmds.clone();

        let router = IpcRouter::start(
            IpcRouterConfig {
                data_dir: dir.clone(),
                port_override: Some(0),
                lan_bind_port: 0,
                download_dir: dir.join("downloads"),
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
            Some(Arc::new(move |cmd| {
                ui_clone.lock().unwrap().push(cmd);
            })),
        )
        .expect("start router");

        let r1 =
            router.handle_rpc_json("tray", r#"{"id":1,"method":"window.openMain","params":{}}"#);
        assert!(r1.ok);
        let r2 = router.handle_rpc_json(
            "tray",
            r#"{"id":2,"method":"window.hideToTray","params":{}}"#,
        );
        assert!(r2.ok);
        let r3 = router.handle_rpc_json(
            "control-bar",
            r#"{"id":3,"method":"window.setBarExpanded","params":{"expanded":false}}"#,
        );
        assert!(r3.ok);
        let r4 = router.handle_rpc_json(
            "control-bar",
            r#"{"id":4,"method":"window.setBarExpanded","params":{}}"#,
        );
        assert!(r4.ok);
        let r5 = router.handle_rpc_json("tray", r#"{"id":5,"method":"app.quit","params":{}}"#);
        assert!(r5.ok);

        let recorded = ui_cmds.lock().unwrap().clone();
        assert!(recorded.contains(&DesktopUiCmd::OpenMainWindow));
        assert!(recorded.contains(&DesktopUiCmd::HideToTray {
            webview_id: "tray".to_string(),
        }));
        assert!(recorded.contains(&DesktopUiCmd::SetControlBarExpanded { expanded: false }));
        assert!(recorded.contains(&DesktopUiCmd::SetControlBarExpanded { expanded: true }));
        assert!(recorded.contains(&DesktopUiCmd::QuitApp));

        router.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn escape_js_json_escapes_unicode_line_and_paragraph_separators() {
        let raw = "{\"msg\":\"hello\u{2028}world\u{2029}!\"}".to_string();
        let escaped = escape_js_json(raw);
        assert!(!escaped.contains('\u{2028}'));
        assert!(!escaped.contains('\u{2029}'));
        assert!(escaped.contains("\\u2028"));
        assert!(escaped.contains("\\u2029"));

        let plain = "{\"ok\":true}".to_string();
        assert_eq!(escape_js_json(plain.clone()), plain);
    }

    #[test]
    fn open_external_url_rejects_disallowed_schemes() {
        for bad in [
            "javascript:alert(1)",
            "file:///C:/Windows/win.ini",
            "data:text/html,<script>alert(1)</script>",
            "vbscript:msgbox(1)",
            "not-a-valid-url",
        ] {
            let err = open_external_url(bad).expect_err(&format!("must reject {bad}"));
            assert!(!err.is_empty());
        }
    }

    #[tokio::test]
    async fn settings_theme_change_emits_sync_theme_and_deep_link_broadcasts() {
        let dir = temp_ipc_dir("theme-deeplink");
        let events: Arc<Mutex<Vec<IpcEventEnvelope>>> = Arc::new(Mutex::new(Vec::new()));
        let ui_cmds: Arc<Mutex<Vec<DesktopUiCmd>>> = Arc::new(Mutex::new(Vec::new()));

        let ev_clone = events.clone();
        let ui_clone = ui_cmds.clone();

        let router = IpcRouter::start(
            IpcRouterConfig {
                data_dir: dir.clone(),
                port_override: Some(0),
                lan_bind_port: 0,
                download_dir: dir.join("downloads"),
                initial_deep_link: None,
                auto_accept: false,
                fake_vdd: true,
                fake_windows: true,
                fake_capture: true,
                fake_input_log: None,
                fake_clipboard: true,
                manage_os_autostart: false,
            },
            Some(Arc::new(move |ev| {
                ev_clone.lock().unwrap().push(ev);
            })),
            Some(Arc::new(move |cmd| {
                ui_clone.lock().unwrap().push(cmd);
            })),
        )
        .expect("start router");

        // Changing light -> dark emits SyncTheme { is_dark: true }
        let res_dark = router.handle_rpc_json(
            "main",
            r#"{"id":1,"method":"settings.update","params":{"theme":"dark"}}"#,
        );
        assert!(res_dark.ok);

        // Redundant dark -> dark should NOT emit a second SyncTheme
        let res_same = router.handle_rpc_json(
            "main",
            r#"{"id":2,"method":"settings.update","params":{"theme":"dark"}}"#,
        );
        assert!(res_same.ok);

        // Changing dark -> light emits SyncTheme { is_dark: false }
        let res_light = router.handle_rpc_json(
            "main",
            r#"{"id":3,"method":"settings.update","params":{"theme":"light"}}"#,
        );
        assert!(res_light.ok);

        // Test ActivateExistingInstance command delivery and router.deliver_deep_link
        let activate_cmd = DesktopUiCmd::ActivateExistingInstance {
            raw_link: Some("iwr://connect?addr=192.168.1.50:21120".to_string()),
        };
        router.emit_ui_cmd(activate_cmd.clone());

        let parsed = iwr_protocol::parse_connect_link("iwr://connect?addr=192.168.1.50:21120")
            .expect("parse connect link");
        router.set_initial_deep_link(parsed.clone());
        router.deliver_deep_link(parsed);

        let consumed = router.handle_rpc_json(
            "main",
            r#"{"id":4,"method":"app.consumeInitialDeepLink","params":{}}"#,
        );
        assert_eq!(
            consumed.result.as_ref().unwrap()["addr"],
            json!("192.168.1.50:21120")
        );

        let recorded_ui = ui_cmds.lock().unwrap().clone();
        let sync_themes: Vec<bool> = recorded_ui
            .iter()
            .filter_map(|c| match c {
                DesktopUiCmd::SyncTheme { is_dark } => Some(*is_dark),
                _ => None,
            })
            .collect();
        assert_eq!(sync_themes, vec![true, false]);
        assert!(recorded_ui.contains(&activate_cmd));

        let recorded_ev = events.lock().unwrap().clone();
        assert!(recorded_ev.iter().any(|e| {
            e.event == "app:deep-link" && e.payload["addr"] == json!("192.168.1.50:21120")
        }));

        router.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn library_events_inactive_host_passwords_session_filtering_and_port_rebind_rollback() {
        let dir = temp_ipc_dir("broadcasts-rebind");
        let events: Arc<Mutex<Vec<IpcEventEnvelope>>> = Arc::new(Mutex::new(Vec::new()));
        let ui_cmds: Arc<Mutex<Vec<DesktopUiCmd>>> = Arc::new(Mutex::new(Vec::new()));

        let ev_clone = events.clone();
        let ui_clone = ui_cmds.clone();

        // 1. Start with occupied port so initial host is None; verify host.setPermanent emits host:passwords
        let blocker1 = TcpListener::bind("0.0.0.0:0").expect("bind blocker1");
        let occupied1 = blocker1.local_addr().unwrap().port();

        let router_offline = IpcRouter::start(
            IpcRouterConfig {
                data_dir: dir.join("offline"),
                port_override: Some(occupied1),
                lan_bind_port: 0,
                download_dir: dir.join("offline-dl"),
                initial_deep_link: None,
                auto_accept: false,
                fake_vdd: true,
                fake_windows: true,
                fake_capture: true,
                fake_input_log: None,
                fake_clipboard: true,
                manage_os_autostart: false,
            },
            Some(Arc::new(move |ev| {
                ev_clone.lock().unwrap().push(ev);
            })),
            Some(Arc::new(move |cmd| {
                ui_clone.lock().unwrap().push(cmd);
            })),
        )
        .expect("start offline router");

        assert!(!router_offline.listen_status().listening);
        let perm_res = router_offline.handle_rpc_json(
            "main",
            r#"{"id":1,"method":"host.setPermanent","params":{"password":"offline-secret"}}"#,
        );
        assert!(perm_res.ok);
        {
            let recorded = events.lock().unwrap();
            assert!(
                recorded.iter().any(|e| {
                    e.event == "host:passwords"
                        && e.payload["temp"] == json!("")
                        && e.payload["hasPermanent"] == json!(true)
                }),
                "host.setPermanent must emit host:passwords even when current_host() is None"
            );
        }

        // 2. Verify library:recents-changed and library:book-changed broadcasts
        events.lock().unwrap().clear();
        assert!(
            router_offline
                .handle_rpc_json(
                    "main",
                    r#"{"id":2,"method":"library.addRecent","params":{"addr":"192.168.1.44:21120","name":"Desk","platform":"windows","lastConnected":1700000100000}}"#,
                )
                .ok
        );
        assert!(
            router_offline
                .handle_rpc_json(
                    "main",
                    r#"{"id":3,"method":"library.removeRecent","params":{"key":"192.168.1.44:21120"}}"#,
                )
                .ok
        );
        assert!(
            router_offline
                .handle_rpc_json(
                    "main",
                    r#"{"id":4,"method":"library.upsertAddressBook","params":{"id":"b1","addr":"10.0.0.8:21120","alias":"NAS"}}"#,
                )
                .ok
        );
        assert!(
            router_offline
                .handle_rpc_json(
                    "main",
                    r#"{"id":5,"method":"library.removeAddressBook","params":{"id":"b1"}}"#,
                )
                .ok
        );
        {
            let recorded = events.lock().unwrap();
            let recents_evs: Vec<_> = recorded
                .iter()
                .filter(|e| e.event == "library:recents-changed")
                .collect();
            assert_eq!(recents_evs.len(), 2);
            assert_eq!(recents_evs[0].payload.as_array().unwrap().len(), 1);
            assert_eq!(recents_evs[1].payload.as_array().unwrap().len(), 0);

            let book_evs: Vec<_> = recorded
                .iter()
                .filter(|e| e.event == "library:book-changed")
                .collect();
            assert_eq!(book_evs.len(), 2);
            assert_eq!(book_evs[0].payload.as_array().unwrap().len(), 1);
            assert_eq!(book_evs[1].payload.as_array().unwrap().len(), 0);
        }

        // 3. Verify sync_session_windows ignores awaiting-approval for ControlBar and closes cancelled approval windows
        ui_cmds.lock().unwrap().clear();
        let make_session = |sid: &str, state: &str| iwr_host::ActiveHostSession {
            session_id: sid.to_string(),
            controller: HelloClientInfo {
                id: "ctrl-1".to_string(),
                name: "Controller".to_string(),
                platform: Platform::Windows,
                host_fingerprint: None,
            },
            remote_addr: "127.0.0.1:50000".to_string(),
            mode: SessionMode::Control,
            started_at: now_epoch_ms(),
            state: state.to_string(),
        };

        router_offline.on_host_runtime_event(HostRuntimeEvent::SessionsChanged {
            sessions: vec![make_session("s-pend", "awaiting-approval")],
        });
        router_offline.on_host_runtime_event(HostRuntimeEvent::IncomingApproval {
            session_id: "s-pend".to_string(),
            client_id: "ctrl-1".to_string(),
            client_name: "Controller".to_string(),
            client_platform: Platform::Windows,
            mode: SessionMode::Control,
            remote_addr: "127.0.0.1:50000".to_string(),
            expires_at: now_epoch_ms() + 60_000,
        });
        {
            let cmds = ui_cmds.lock().unwrap();
            assert!(cmds.contains(&DesktopUiCmd::SyncActiveSessions { count: 0 }));
            assert!(cmds.contains(&DesktopUiCmd::OpenApprovalWindow {
                session_id: "s-pend".to_string()
            }));
        }

        // Cancelled awaiting-approval session closes approval window immediately
        ui_cmds.lock().unwrap().clear();
        router_offline
            .on_host_runtime_event(HostRuntimeEvent::SessionsChanged { sessions: vec![] });
        {
            let cmds = ui_cmds.lock().unwrap();
            assert!(cmds.contains(&DesktopUiCmd::CloseApprovalWindow {
                session_id: "s-pend".to_string()
            }));
            assert!(cmds.contains(&DesktopUiCmd::SyncActiveSessions { count: 0 }));
        }

        // Connected session opens ControlBar (count = 1), awaiting-approval does not inflate count
        ui_cmds.lock().unwrap().clear();
        router_offline.on_host_runtime_event(HostRuntimeEvent::SessionsChanged {
            sessions: vec![
                make_session("s-conn", "connected"),
                make_session("s-pend2", "awaiting-approval"),
            ],
        });
        {
            let cmds = ui_cmds.lock().unwrap();
            assert!(cmds.contains(&DesktopUiCmd::SyncActiveSessions { count: 1 }));
        }

        // Activating Privacy Curtain hides ControlBar (count = 0) while session stays connected
        ui_cmds.lock().unwrap().clear();
        router_offline.on_host_runtime_event(HostRuntimeEvent::PrivacyCurtainChanged {
            enabled: true,
        });
        {
            let cmds = ui_cmds.lock().unwrap();
            assert!(cmds.contains(&DesktopUiCmd::SyncActiveSessions { count: 0 }));
        }

        // Subsequent SessionsChanged while Privacy Curtain is ON keeps ControlBar hidden (count = 0)
        ui_cmds.lock().unwrap().clear();
        router_offline.on_host_runtime_event(HostRuntimeEvent::SessionsChanged {
            sessions: vec![make_session("s-conn", "connected")],
        });
        {
            let cmds = ui_cmds.lock().unwrap();
            assert!(cmds.contains(&DesktopUiCmd::SyncActiveSessions { count: 0 }));
        }

        // Disabling Privacy Curtain while still connected restores ControlBar (count = 1)
        ui_cmds.lock().unwrap().clear();
        router_offline.on_host_runtime_event(HostRuntimeEvent::PrivacyCurtainChanged {
            enabled: false,
        });
        {
            let cmds = ui_cmds.lock().unwrap();
            assert!(cmds.contains(&DesktopUiCmd::SyncActiveSessions { count: 1 }));
        }

        router_offline.shutdown();
        drop(blocker1);

        // 4. Pre-bind rollback when switching from an active listening port to an occupied port
        let port_good = pick_free_port();
        let blocker2 = TcpListener::bind("0.0.0.0:0").expect("bind blocker2");
        let port_busy = blocker2.local_addr().unwrap().port();

        let online_dir = dir.join("online");
        {
            let pre = DesktopStore::open(&online_dir).expect("open pre");
            pre.update_settings(SettingsPatch {
                listen_port: Some(port_good),
                ..Default::default()
            })
            .expect("seed port_good");
        }
        let router_online = IpcRouter::start(
            IpcRouterConfig {
                data_dir: online_dir,
                port_override: None,
                lan_bind_port: 0,
                download_dir: dir.join("online-dl"),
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
        .expect("start online router");

        assert!(router_online.listen_status().listening);
        assert_eq!(router_online.listen_status().port, port_good);
        assert_eq!(
            router_online.close_behavior(),
            crate::store::CloseBehavior::Ask
        );
        let set_cb = router_online.handle_rpc_json(
            "main",
            r#"{"id":9,"method":"settings.update","params":{"closeBehavior":"minimize"}}"#,
        );
        assert!(set_cb.ok);
        assert_eq!(
            router_online.close_behavior(),
            crate::store::CloseBehavior::Minimize
        );
        let original_temp_pw = router_online.temp_password();
        assert_eq!(original_temp_pw.len(), 6);

        let fail_rebind = router_online.handle_rpc_json(
            "main",
            &serde_json::to_string(&json!({
                "id": 10,
                "method": "settings.update",
                "params": { "listenPort": port_busy, "closeBehavior": "quit" },
            }))
            .unwrap(),
        );
        assert!(!fail_rebind.ok, "rebind to occupied port must fail cleanly");
        assert!(
            fail_rebind
                .error
                .as_deref()
                .unwrap_or("")
                .contains("已被占用"),
            "unexpected error: {:?}",
            fail_rebind.error
        );
        assert!(
            router_online.listen_status().listening,
            "previous host must remain listening after failed pre-bind"
        );
        assert_eq!(router_online.listen_status().port, port_good);
        assert_eq!(
            router_online.close_behavior(),
            crate::store::CloseBehavior::Minimize,
            "closeBehavior must remain unchanged when port rebind fails"
        );
        assert_eq!(
            router_online.temp_password(),
            original_temp_pw,
            "temporary password must be preserved when pre-bind fails"
        );
        let stored_after = router_online
            .handle_rpc_json("main", r#"{"id":11,"method":"settings.get","params":{}}"#);
        assert_eq!(stored_after.result.unwrap()["listenPort"], json!(port_good));

        // 5. Beacon omits static addrs so iwr-lan dynamically refreshes NIC IPs; verbatim prefix stripped
        let beacon = build_beacon_if_active(
            "0123456789abcdef",
            &Settings::default(),
            &router_online.listen_status(),
            true,
        )
        .expect("active beacon");
        assert!(beacon.addrs.is_empty());
        assert_eq!(beacon.mac, None);
        let live_beacon = build_beacon_if_active(
            "0123456789abcdef",
            &Settings::default(),
            &router_online.listen_status(),
            false,
        )
        .expect("active live beacon");
        assert_eq!(live_beacon.mac, iwr_lan::cached_primary_mac_addr());
        assert_eq!(
            strip_win32_verbatim_prefix(Path::new(r"\\?\C:\Users\demo\file,1.txt")),
            r"C:\Users\demo\file,1.txt"
        );
        assert_eq!(
            strip_win32_verbatim_prefix(Path::new(r"\\?\UNC\server\share\a.txt")),
            r"\\server\share\a.txt"
        );

        router_online.shutdown();
        drop(blocker2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn serialize_vd_status_marks_companion_driver_when_snug_installed_on_macos() {
        let base_none = iwr_host::VirtualDisplayStatus {
            supported: false,
            driver: iwr_protocol::VirtualDisplayDriver::None,
            max_displays: 0,
            displays: Vec::new(),
            privacy_curtain: false,
            privacy_curtain_enabled: false,
            privacy_curtain_supported: false,
            privacy_curtain_policy: PrivacyCurtainPolicy::Off,
        };

        let mac_installed =
            serialize_vd_status_with_snug_flags(base_none.clone(), true, false, true)
                .expect("serialize macOS Snug installed status");
        assert_eq!(mac_installed["supported"], json!(true));
        assert_eq!(mac_installed["driver"], json!("companion"));
        assert_eq!(mac_installed["snugInstalled"], json!(true));
        assert_eq!(mac_installed["snugRunning"], json!(false));

        let mac_missing =
            serialize_vd_status_with_snug_flags(base_none.clone(), false, false, true)
                .expect("serialize macOS Snug missing status");
        assert_eq!(mac_missing["supported"], json!(false));
        assert_eq!(mac_missing["driver"], json!("none"));
        assert_eq!(mac_missing["snugInstalled"], json!(false));

        let non_mac = serialize_vd_status_with_snug_flags(base_none, true, false, false)
            .expect("serialize non-macOS status");
        assert_eq!(non_mac["supported"], json!(false));
        assert_eq!(non_mac["driver"], json!("none"));
    }

    #[test]
    fn macos_perms_probe_output_parses_cli_json_and_rejects_malformed_stdout() {
        for (raw, expected) in [
            (
                b"{\"screen\":true,\"accessibility\":false}\n".as_slice(),
                Some((true, false)),
            ),
            (
                b"{\"screen\":false,\"accessibility\":true}\n".as_slice(),
                Some((false, true)),
            ),
            (b"{\"screen\":true}\n".as_slice(), None),
            (
                b"{\"screen\":\"granted\",\"accessibility\":true}\n".as_slice(),
                None,
            ),
            (
                b"error: Unrecognized option: 'check-macos-perms'\n".as_slice(),
                None,
            ),
            (b"".as_slice(), None),
        ] {
            assert_eq!(parse_macos_perms_probe_output(raw), expected);
        }
    }

    #[test]
    fn missing_macos_tcc_service_never_resets_already_granted_permissions() {
        use crate::macos_perm_helper::MacosPermKind;

        assert_eq!(
            missing_macos_tcc_service(MacosPermKind::Screen, false, false),
            Some("ScreenCapture")
        );
        assert_eq!(
            missing_macos_tcc_service(MacosPermKind::Screen, false, true),
            Some("ScreenCapture")
        );
        assert_eq!(
            missing_macos_tcc_service(MacosPermKind::Screen, true, false),
            None
        );
        assert_eq!(
            missing_macos_tcc_service(MacosPermKind::Screen, true, true),
            None
        );

        assert_eq!(
            missing_macos_tcc_service(MacosPermKind::Accessibility, false, false),
            Some("Accessibility")
        );
        assert_eq!(
            missing_macos_tcc_service(MacosPermKind::Accessibility, true, false),
            Some("Accessibility")
        );
        assert_eq!(
            missing_macos_tcc_service(MacosPermKind::Accessibility, false, true),
            None
        );
        assert_eq!(
            missing_macos_tcc_service(MacosPermKind::Accessibility, true, true),
            None
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn run_macos_perms_subprocess_probe_checks_exit_status_and_parses_stdout() {
        use std::os::unix::fs::PermissionsExt;

        let dir = temp_ipc_dir("macos-probe");
        fs::create_dir_all(&dir).expect("create probe temp dir");

        let write_script = |name: &str, body: &str| -> PathBuf {
            let p = dir.join(name);
            fs::write(&p, body).expect("write probe script");
            fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).expect("chmod probe script");
            p
        };

        let ok_script = write_script(
            "probe-ok.sh",
            "#!/bin/sh\nif [ \"$1\" = \"--check-macos-perms\" ]; then\n  printf '{\"screen\":true,\"accessibility\":false}\\n'\n  exit 0\nfi\nexit 2\n",
        );
        assert_eq!(
            run_macos_perms_subprocess_probe(&ok_script),
            Some((true, false))
        );

        let fail_script = write_script(
            "probe-fail.sh",
            "#!/bin/sh\nprintf '{\"screen\":true,\"accessibility\":true}\\n'\nexit 101\n",
        );
        assert_eq!(run_macos_perms_subprocess_probe(&fail_script), None);

        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn ipc_handles_winlogon_service_unlock_settings_and_encrypted_unlock_creds() {
        let dir = temp_ipc_dir("unlock-ipc");
        let port = pick_free_port();
        let router = IpcRouter::start(
            IpcRouterConfig {
                data_dir: dir.clone(),
                port_override: Some(port),
                lan_bind_port: 0,
                download_dir: dir.join("dl"),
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
        .expect("start IpcRouter");

        let call = |id: u64, method: &str, params: Value| -> IpcResponse {
            let raw = serde_json::to_string(&json!({
                "id": id,
                "method": method,
                "params": params,
            }))
            .unwrap();
            router.handle_rpc_json("main", &raw)
        };

        let svc = call(1, "host.winlogonServiceStatus", json!({}));
        assert!(svc.ok);
        assert_eq!(svc.result.unwrap()["supported"], json!(cfg!(windows)));

        let upd = call(
            2,
            "settings.update",
            json!({
                "autoLockOnDisconnect": "if_was_locked",
                "allowRemoteUnlock": false,
                "requireAuthForSavedPassword": false,
            }),
        );
        assert!(upd.ok, "settings.update failed: {:?}", upd.error);
        let upd_res = upd.result.unwrap();
        assert_eq!(upd_res["autoLockOnDisconnect"], json!("if_was_locked"));
        assert_eq!(upd_res["allowRemoteUnlock"], json!(false));

        let set_cred = call(
            3,
            "library.setSavedUnlockCredential",
            json!({
                "fingerprint": "0123456789ABCDEF",
                "cred": { "password": "desk-unlock-secret" },
            }),
        );
        assert!(set_cred.ok, "setSavedUnlockCredential failed: {:?}", set_cred.error);

        let get_cred = call(
            4,
            "library.getSavedUnlockCredential",
            json!({ "fingerprint": "0123456789abcdef" }),
        );
        assert!(get_cred.ok);
        assert_eq!(
            get_cred.result.unwrap(),
            json!({ "password": "desk-unlock-secret" })
        );

        let clr_cred = call(
            5,
            "library.setSavedUnlockCredential",
            json!({ "fingerprint": "0123456789abcdef", "cred": null }),
        );
        assert!(clr_cred.ok);
        let get_cleared = call(
            6,
            "library.getSavedUnlockCredential",
            json!({ "fingerprint": "0123456789abcdef" }),
        );
        assert!(get_cleared.ok);
        assert_eq!(get_cleared.result.unwrap(), Value::Null);

        router.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn ipc_local_auth_and_authenticated_unlock_credential_handlers() {
        let dir = temp_ipc_dir("local-auth-ipc");
        let port = pick_free_port();
        let router = IpcRouter::start(
            IpcRouterConfig {
                data_dir: dir.clone(),
                port_override: Some(port),
                lan_bind_port: 0,
                download_dir: dir.join("dl"),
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
        .expect("start IpcRouter");

        let call = |id: u64, method: &str, params: Value| -> IpcResponse {
            let raw = serde_json::to_string(&json!({
                "id": id,
                "method": method,
                "params": params,
            }))
            .unwrap();
            router.handle_rpc_json("main", &raw)
        };

        // 1. requireAuthForSavedPassword defaults true and round-trips through false/true.
        let s0 = call(1, "settings.get", json!({})).result.unwrap();
        assert_eq!(s0["requireAuthForSavedPassword"], json!(true));
        let s_off = call(
            2,
            "settings.update",
            json!({ "requireAuthForSavedPassword": false }),
        )
        .result
        .unwrap();
        assert_eq!(s_off["requireAuthForSavedPassword"], json!(false));
        let s1 = call(
            200,
            "settings.update",
            json!({ "requireAuthForSavedPassword": true }),
        )
        .result
        .unwrap();
        assert_eq!(s1["requireAuthForSavedPassword"], json!(true));

        // 2. library.hasSavedPassword
        assert_eq!(
            call(3, "library.hasSavedPassword", json!({ "key": "peer-1" }))
                .result
                .unwrap(),
            json!({ "hasSaved": false })
        );
        assert!(call(
            4,
            "library.setSavedPassword",
            json!({ "key": "peer-1", "password": "pw1" })
        )
        .ok);
        assert_eq!(
            call(5, "library.hasSavedPassword", json!({ "key": "peer-1" }))
                .result
                .unwrap(),
            json!({ "hasSaved": true })
        );

        // 3. Not-found short-circuit does NOT prompt OS auth.
        std::env::set_var("IWR_FAKE_LOCAL_AUTH", "cancel");
        let missing_read = call(
            6,
            "library.readSavedUnlockCredentialAuthenticated",
            json!({
                "fingerprint": "0123456789abcdef",
                "reason": "test",
            }),
        );
        assert!(missing_read.ok);
        assert_eq!(
            missing_read.result.unwrap(),
            json!({ "ok": false, "error": "not_found" })
        );

        let missing_meta = call(
            7,
            "library.getSavedUnlockMeta",
            json!({ "fingerprint": "0123456789abcdef" }),
        );
        assert_eq!(
            missing_meta.result.unwrap(),
            json!({ "hasSaved": false, "autoUnlock": false })
        );

        let missing_rem = call(
            8,
            "library.removeSavedUnlockCredential",
            json!({ "fingerprint": "0123456789abcdef", "reason": "test" }),
        );
        assert_eq!(missing_rem.result.unwrap(), json!({ "ok": true }));

        // 4. Save unlock credential with autoUnlock=true.
        assert!(call(
            9,
            "library.setSavedUnlockCredential",
            json!({
                "fingerprint": "0123456789ABCDEF",
                "cred": { "password": "os-pw", "autoUnlock": true },
            })
        )
        .ok);
        assert_eq!(
            call(
                10,
                "library.getSavedUnlockMeta",
                json!({ "fingerprint": "0123456789abcdef" })
            )
            .result
            .unwrap(),
            json!({ "hasSaved": true, "autoUnlock": true })
        );

        // 5. Canceled auth blocks read & enable autoUnlock & remove, but disabling autoUnlock skips auth.
        std::env::set_var("IWR_FAKE_LOCAL_AUTH", "cancel");
        assert!(!call(
            110,
            "library.getSavedUnlockCredential",
            json!({
                "fingerprint": "0123456789abcdef",
                "reason": "unlock",
                "sessionScopeId": "s1",
            })
        )
        .ok);
        assert!(!call(
            111,
            "library.setSavedUnlockCredential",
            json!({
                "fingerprint": "0123456789abcdef",
                "cred": null,
                "reason": "clear",
                "sessionScopeId": "s1",
            })
        )
        .ok);
        assert!(!call(
            112,
            "library.setSavedUnlockCredential",
            json!({
                "fingerprint": "0123456789abcdef",
                "cred": { "password": "" },
                "reason": "clear",
                "sessionScopeId": "s1",
            })
        )
        .ok);
        assert_eq!(
            call(
                11,
                "library.readSavedUnlockCredentialAuthenticated",
                json!({
                    "fingerprint": "0123456789abcdef",
                    "reason": "unlock",
                    "sessionScopeId": "s1",
                })
            )
            .result
            .unwrap(),
            json!({ "ok": false, "error": "canceled" })
        );
        assert_eq!(
            call(
                12,
                "library.updateSavedUnlockAuto",
                json!({
                    "fingerprint": "0123456789abcdef",
                    "autoUnlock": false,
                    "reason": "disable",
                })
            )
            .result
            .unwrap(),
            json!({ "ok": true })
        );
        assert_eq!(
            call(
                13,
                "library.getSavedUnlockMeta",
                json!({ "fingerprint": "0123456789abcdef" })
            )
            .result
            .unwrap(),
            json!({ "hasSaved": true, "autoUnlock": false })
        );
        assert_eq!(
            call(
                14,
                "library.updateSavedUnlockAuto",
                json!({
                    "fingerprint": "0123456789abcdef",
                    "autoUnlock": true,
                    "reason": "enable",
                })
            )
            .result
            .unwrap(),
            json!({ "ok": false, "error": "canceled" })
        );

        // 6. Allow auth populates 60s grace lease; clearLocalAuthSession invalidates it.
        std::env::set_var("IWR_FAKE_LOCAL_AUTH", "allow");
        assert_eq!(
            call(
                15,
                "security.authenticateLocalOwner",
                json!({
                    "reason": "owner check",
                    "sessionScopeId": "s1",
                    "targetKey": "0123456789abcdef",
                })
            )
            .result
            .unwrap(),
            json!({ "ok": true })
        );
        std::env::set_var("IWR_FAKE_LOCAL_AUTH", "cancel");
        // Grace hit even while fake env is "cancel"!
        assert_eq!(
            call(
                160,
                "library.getSavedUnlockCredential",
                json!({
                    "fingerprint": "0123456789ABCDEF",
                    "reason": "unlock",
                    "sessionScopeId": "s1",
                })
            )
            .result
            .unwrap(),
            json!({ "password": "os-pw", "autoUnlock": false })
        );
        assert_eq!(
            call(
                16,
                "library.readSavedUnlockCredentialAuthenticated",
                json!({
                    "fingerprint": "0123456789abcdef",
                    "reason": "unlock",
                    "sessionScopeId": "s1",
                })
            )
            .result
            .unwrap(),
            json!({ "ok": true, "password": "os-pw", "autoUnlock": false })
        );
        assert_eq!(
            call(
                17,
                "security.clearLocalAuthSession",
                json!({ "sessionScopeId": "s1" })
            )
            .result
            .unwrap(),
            json!({ "ok": true })
        );
        assert_eq!(
            call(
                18,
                "library.removeSavedUnlockCredential",
                json!({
                    "fingerprint": "0123456789abcdef",
                    "reason": "remove",
                    "sessionScopeId": "s1",
                })
            )
            .result
            .unwrap(),
            json!({ "ok": false, "error": "canceled" })
        );

        // 7. not_configured never deadlocks removal.
        std::env::set_var("IWR_FAKE_LOCAL_AUTH", "not_configured");
        assert_eq!(
            call(
                19,
                "library.removeSavedUnlockCredential",
                json!({
                    "fingerprint": "0123456789abcdef",
                    "reason": "remove",
                })
            )
            .result
            .unwrap(),
            json!({ "ok": true })
        );
        assert_eq!(
            call(
                20,
                "library.getSavedUnlockMeta",
                json!({ "fingerprint": "0123456789abcdef" })
            )
            .result
            .unwrap(),
            json!({ "hasSaved": false, "autoUnlock": false })
        );

        std::env::remove_var("IWR_FAKE_LOCAL_AUTH");
        router.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn clipboard_read_content_distinguishes_empty_text_and_png_image() {
        let dir = temp_ipc_dir("clip-content");
        let dl_dir = dir.join("downloads");
        fs::create_dir_all(&dl_dir).unwrap();
        let cfg = IpcRouterConfig {
            data_dir: dir.clone(),
            port_override: Some(0),
            lan_bind_port: 0,
            download_dir: dl_dir,
            initial_deep_link: None,
            auto_accept: false,
            fake_vdd: true,
            fake_windows: true,
            fake_capture: true,
            fake_input_log: None,
            fake_clipboard: true,
            manage_os_autostart: false,
        };
        let router = IpcRouter::start(cfg, None, None).expect("start router");
        let call = |id: u64, method: &str, params: Value| -> IpcResponse {
            let raw = serde_json::to_string(&json!({
                "id": id,
                "method": method,
                "params": params,
            }))
            .unwrap();
            router.handle_rpc_json("main", &raw)
        };

        assert_eq!(
            call(1, "clipboard.readContent", json!({})).result.unwrap(),
            json!({ "kind": "empty" })
        );

        assert!(call(2, "clipboard.write", json!({ "text": "hello img" })).ok);
        assert_eq!(
            call(3, "clipboard.readContent", json!({})).result.unwrap(),
            json!({ "kind": "text", "text": "hello img" })
        );

        let png_1x1: &[u8] = &[
            137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1,
            8, 6, 0, 0, 0, 31, 21, 196, 137, 0, 0, 0, 13, 73, 68, 65, 84, 120, 156, 99, 248, 207,
            192, 240, 31, 0, 5, 0, 1, 255, 137, 153, 61, 29, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66,
            96, 130,
        ];
        router
            .clipboard
            .write_image_from_controller(png_1x1, iwr_protocol::ClipboardImageMime::Png)
            .expect("write png image");
        assert_eq!(
            call(4, "clipboard.readContent", json!({})).result.unwrap(),
            json!({
                "kind": "image",
                "mime": "image/png",
                "base64": encode_base64(png_1x1),
            })
        );

        assert!(call(5, "clipboard.write", json!({ "text": "reset" })).ok);
        assert_eq!(
            call(
                6,
                "clipboard.writeImage",
                json!({ "base64": encode_base64(png_1x1) })
            )
            .result
            .unwrap(),
            json!({ "ok": true })
        );
        assert_eq!(
            router.clipboard.poll_host_image_change(),
            None,
            "clipboard.writeImage must arm self-echo guard"
        );
        assert_eq!(
            call(7, "clipboard.readContent", json!({})).result.unwrap(),
            json!({
                "kind": "image",
                "mime": "image/png",
                "base64": encode_base64(png_1x1),
            })
        );
        assert_eq!(
            call(8, "clipboard.writeImage", json!({ "base64": "" }))
                .result
                .unwrap(),
            json!({ "ok": false })
        );

        router.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn perform_edit_action_parses_all_valid_actions_and_rejects_invalid_ones() {
        let dir = temp_ipc_dir("edit-action");
        let dl_dir = dir.join("downloads");
        fs::create_dir_all(&dl_dir).unwrap();
        let cfg = IpcRouterConfig {
            data_dir: dir.clone(),
            port_override: Some(0),
            lan_bind_port: 0,
            download_dir: dl_dir,
            initial_deep_link: None,
            auto_accept: false,
            fake_vdd: true,
            fake_windows: true,
            fake_capture: true,
            fake_input_log: None,
            fake_clipboard: true,
            manage_os_autostart: false,
        };
        let emitted: Arc<Mutex<Vec<DesktopUiCmd>>> = Arc::new(Mutex::new(Vec::new()));
        let emitted_cb = emitted.clone();
        let ui_cb: UiCommandCallback = Arc::new(move |cmd| {
            emitted_cb.lock().unwrap().push(cmd);
        });
        let router = IpcRouter::start(cfg, None, Some(ui_cb)).expect("start router");
        let call = |id: u64, params: Value| -> IpcResponse {
            let raw = serde_json::to_string(&json!({
                "id": id,
                "method": "perform_edit_action",
                "params": params,
            }))
            .unwrap();
            router.handle_rpc_json("main", &raw)
        };

        let expected = [
            ("undo", EditMenuAction::Undo),
            ("redo", EditMenuAction::Redo),
            ("cut", EditMenuAction::Cut),
            ("copy", EditMenuAction::Copy),
            ("paste", EditMenuAction::Paste),
            ("selectAll", EditMenuAction::SelectAll),
        ];

        for (idx, (raw_action, expected_enum)) in expected.iter().enumerate() {
            let resp = call((idx + 1) as u64, json!({ "action": raw_action }));
            assert!(resp.ok, "expected {raw_action} to succeed: {:?}", resp.error);
            assert_eq!(resp.result.unwrap(), json!({ "ok": true }));
            let recorded = emitted.lock().unwrap();
            assert_eq!(
                recorded.last(),
                Some(&DesktopUiCmd::PerformEditAction(*expected_enum))
            );
        }

        let before_invalid = emitted.lock().unwrap().len();
        for (idx, bad_params) in [
            json!({}),
            json!({ "action": "" }),
            json!({ "action": "selectall" }),
            json!({ "action": "delete" }),
            json!({ "action": 123 }),
        ]
        .into_iter()
        .enumerate()
        {
            let resp = call((100 + idx) as u64, bad_params);
            assert!(!resp.ok, "expected invalid action to fail");
        }
        assert_eq!(emitted.lock().unwrap().len(), before_invalid);

        router.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn privacy_policy_set_and_settings_update_sync_store_host_and_vd_status() {
        let dir = temp_ipc_dir("privacy-policy-ipc");
        let events: Arc<Mutex<Vec<IpcEventEnvelope>>> = Arc::new(Mutex::new(Vec::new()));
        let ev_sink = events.clone();
        let on_event: EventCallback = Arc::new(move |ev| {
            ev_sink.lock().unwrap().push(ev);
        });

        let router = IpcRouter::start(
            IpcRouterConfig {
                data_dir: dir.clone(),
                port_override: Some(0),
                lan_bind_port: 0,
                download_dir: dir.join("dl"),
                initial_deep_link: None,
                auto_accept: false,
                fake_vdd: true,
                fake_windows: true,
                fake_capture: true,
                fake_input_log: None,
                fake_clipboard: true,
                manage_os_autostart: false,
            },
            Some(on_event),
            None,
        )
        .expect("start router");

        let call = |id: u64, method: &str, params: Value| -> IpcResponse {
            router.handle_rpc_json(
                "main",
                &json!({
                    "id": id,
                    "method": method,
                    "params": params,
                })
                .to_string(),
            )
        };

        // Initial defaults: privacyCurtainPolicy == "auto", privacyCurtainEnabled == true, privacyCurtain == false.
        let initial_settings = call(1, "settings.get", json!({})).result.unwrap();
        assert_eq!(initial_settings["privacyCurtainPolicy"], json!("auto"));
        assert_eq!(initial_settings["autoLockOnDisconnect"], json!("auto"));
        let initial_vd = call(2, "host.vdStatus", json!({})).result.unwrap();
        assert_eq!(initial_vd["privacyCurtainPolicy"], json!("auto"));
        assert_eq!(initial_vd["privacyCurtainEnabled"], json!(true));
        assert_eq!(initial_vd["privacyCurtain"], json!(false));

        // host.privacyPolicySet("always") -> updates store, host, and emits settings:changed.
        let set_always = call(3, "host.privacyPolicySet", json!({ "policy": "always" }));
        assert!(set_always.ok, "{:?}", set_always.error);
        assert_eq!(set_always.result.unwrap(), json!("always"));
        let after_always = call(4, "settings.get", json!({})).result.unwrap();
        assert_eq!(after_always["privacyCurtainPolicy"], json!("always"));
        assert_eq!(after_always["privacyCurtain"], json!(true));
        assert_eq!(
            call(5, "host.vdStatus", json!({})).result.unwrap()["privacyCurtainPolicy"],
            json!("always")
        );

        // host.privacySet(false) -> maps to "off".
        let set_off = call(6, "host.privacySet", json!({ "enabled": false }));
        assert!(set_off.ok);
        assert_eq!(set_off.result.unwrap(), json!(false));
        let after_off = call(7, "settings.get", json!({})).result.unwrap();
        assert_eq!(after_off["privacyCurtainPolicy"], json!("off"));
        assert_eq!(after_off["privacyCurtain"], json!(false));
        let vd_off = call(8, "host.vdStatus", json!({})).result.unwrap();
        assert_eq!(vd_off["privacyCurtainPolicy"], json!("off"));
        assert_eq!(vd_off["privacyCurtainEnabled"], json!(false));

        // settings.update({ privacyCurtainPolicy: "auto" }) -> updates running host runtime too.
        let upd = call(
            9,
            "settings.update",
            json!({ "privacyCurtainPolicy": "auto" }),
        );
        assert!(upd.ok, "{:?}", upd.error);
        assert_eq!(upd.result.unwrap()["privacyCurtainPolicy"], json!("auto"));
        assert_eq!(
            call(10, "host.vdStatus", json!({})).result.unwrap()["privacyCurtainPolicy"],
            json!("auto")
        );

        assert!(events
            .lock()
            .unwrap()
            .iter()
            .any(|e| e.event == "settings:changed"));

        router.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn active_downloads_enforces_64_entry_cap_and_cleans_up_part_on_finalize_error() {
        let dir = temp_ipc_dir("dl-cap-cleanup");
        let dl_dir = dir.join("downloads");
        fs::create_dir_all(&dl_dir).unwrap();

        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("build tokio runtime");
        let _enter = rt.enter();

        let cfg = IpcRouterConfig {
            data_dir: dir.clone(),
            port_override: Some(0),
            lan_bind_port: 0,
            download_dir: dl_dir.clone(),
            initial_deep_link: None,
            auto_accept: false,
            fake_vdd: true,
            fake_windows: true,
            fake_capture: true,
            fake_input_log: None,
            fake_clipboard: true,
            manage_os_autostart: false,
        };
        let router = IpcRouter::start(cfg, None, None).expect("start router");

        let chunk_b64 = encode_base64(b"abc");
        for i in 0..64 {
            let resp = router.handle_rpc_json(
                "viewer-1",
                &json!({
                    "id": i + 1,
                    "method": "files.saveDownloadChunk",
                    "params": {
                        "downloadId": format!("dl-{i}"),
                        "name": format!("file-{i}.bin"),
                        "chunkBase64": chunk_b64,
                    }
                })
                .to_string(),
            );
            assert!(resp.ok, "64 concurrent downloads should succeed: {:?}", resp.error);
        }

        // 65th concurrent download must be rejected
        let over_cap = router.handle_rpc_json(
            "viewer-1",
            &json!({
                "id": 65,
                "method": "files.saveDownloadChunk",
                "params": {
                    "downloadId": "dl-overflow",
                    "name": "overflow.bin",
                    "chunkBase64": chunk_b64,
                }
            })
            .to_string(),
        );
        assert!(!over_cap.ok, "65th concurrent download must be rejected");

        // Remove temp file of dl-0 and delete download_dir? Instead, remove temp_path on disk
        // so finishDownload fails on rename and verify no stale entry or .part remains.
        let part_files: Vec<_> = fs::read_dir(&dl_dir)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .collect();
        assert_eq!(part_files.len(), 64);

        // Simulate write error cleanup: read-only file handle isn't portable, so test finalize error
        // by removing one .part before finishDownload -> finishDownload fails rename and cleans up.
        let dl0_part = part_files
            .iter()
            .find(|p| p.file_name().is_some_and(|n| n.to_string_lossy().contains("file-0.bin")))
            .expect("find dl-0 part")
            .clone();
        fs::remove_file(&dl0_part).unwrap();
        let fin_err = router.handle_rpc_json(
            "viewer-1",
            &json!({
                "id": 66,
                "method": "files.finishDownload",
                "params": { "downloadId": "dl-0", "name": "file-0.bin" }
            })
            .to_string(),
        );
        assert!(!fin_err.ok, "finishDownload with missing .part must fail");
        assert!(!dl0_part.exists());

        router.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn vdd_guide_settings_vd_probe_and_install_driver_rpc_validation() {
        let dir = temp_ipc_dir("vd-probe-install-ipc");
        let router = IpcRouter::start(
            IpcRouterConfig {
                data_dir: dir.clone(),
                port_override: Some(0),
                lan_bind_port: 0,
                download_dir: dir.join("dl"),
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

        let call = |id: u64, method: &str, params: Value| -> IpcResponse {
            router.handle_rpc_json(
                "main",
                &json!({
                    "id": id,
                    "method": method,
                    "params": params,
                })
                .to_string(),
            )
        };

        // 1. settings.get / settings.update round-trip for vddGuideSeen and vddBannerDismissed
        let s0 = call(1, "settings.get", json!({})).result.unwrap();
        assert_eq!(s0["vddGuideSeen"], json!(false));
        assert_eq!(s0["vddBannerDismissed"], json!(false));

        let s_upd = call(
            2,
            "settings.update",
            json!({ "vddGuideSeen": true, "vddBannerDismissed": true }),
        );
        assert!(s_upd.ok, "{:?}", s_upd.error);
        let s1 = s_upd.result.unwrap();
        assert_eq!(s1["vddGuideSeen"], json!(true));
        assert_eq!(s1["vddBannerDismissed"], json!(true));
        let s2 = call(3, "settings.get", json!({})).result.unwrap();
        assert_eq!(s2["vddGuideSeen"], json!(true));
        assert_eq!(s2["vddBannerDismissed"], json!(true));

        // 2. host.vdProbe returns valid platform, status, ready, companionDisplays, and OS fields
        let probe_resp = call(4, "host.vdProbe", json!({}));
        assert!(probe_resp.ok, "{:?}", probe_resp.error);
        let probe = probe_resp.result.unwrap();
        assert_eq!(probe["platform"], json!(Platform::current()));
        assert!(probe["status"].is_object());
        assert!(probe["ready"].is_boolean());
        assert!(probe["companionDisplays"].is_array());
        #[cfg(target_os = "macos")]
        {
            assert!(probe["snugInstalled"].is_boolean());
            assert!(probe["snugRunning"].is_boolean());
            assert!(probe["snugConfiguredScreens"].is_number());
        }
        #[cfg(target_os = "windows")]
        {
            assert!(probe["parsecVddReady"].is_boolean());
            assert!(probe["mttVddReady"].is_boolean());
            assert!(probe["mttVddInstalled"].is_boolean());
            assert!(probe["wingetAvailable"].is_boolean());
        }
        #[cfg(target_os = "linux")]
        {
            assert!(matches!(
                probe["linuxDisplayEnv"].as_str(),
                Some("xwayland" | "x11" | "wayland" | "headless")
            ));
        }

        // 3. host.vdInstallDriver rejects arbitrary/command-injection target strings
        for bad in [
            json!({}),
            json!({ "target": "" }),
            json!({ "target": "parsec-vdd & calc.exe" }),
            json!({ "target": "Parsec.ParsecVDD" }),
            json!({ "target": "../../cmd" }),
            json!({ "target": 123 }),
        ] {
            let err_resp = call(5, "host.vdInstallDriver", bad);
            assert!(!err_resp.ok, "expected invalid target to fail");
        }

        #[cfg(not(windows))]
        {
            for valid_target in ["parsec-vdd", "mtt-vdd"] {
                let res = call(6, "host.vdInstallDriver", json!({ "target": valid_target }));
                assert!(res.ok, "{:?}", res.error);
                let body = res.result.unwrap();
                assert_eq!(body["ok"], json!(false));
                assert_eq!(body["launched"], json!(false));
                assert_eq!(body["error"], json!("unsupported_platform"));
            }
        }

        router.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn ipc_wake_on_lan_sends_magic_packet_and_auto_learns_lan_peer_mac() {
        let dir = temp_ipc_dir("wol-ipc");
        let dl_dir = dir.join("downloads");
        let host_port = pick_free_port();
        let events: Arc<Mutex<Vec<IpcEventEnvelope>>> = Arc::new(Mutex::new(Vec::new()));
        let ev_clone = events.clone();

        let router = IpcRouter::start(
            IpcRouterConfig {
                data_dir: dir.clone(),
                port_override: Some(host_port),
                lan_bind_port: 0,
                download_dir: dl_dir,
                initial_deep_link: None,
                auto_accept: false,
                fake_vdd: true,
                fake_windows: true,
                fake_capture: true,
                fake_input_log: None,
                fake_clipboard: true,
                manage_os_autostart: false,
            },
            Some(Arc::new(move |ev| {
                ev_clone.lock().unwrap().push(ev);
            })),
            None,
        )
        .expect("start IpcRouter");

        let call = |id: u64, method: &str, params: Value| -> IpcResponse {
            let raw = serde_json::to_string(&json!({
                "id": id,
                "method": method,
                "params": params,
            }))
            .unwrap();
            router.handle_rpc_json("main", &raw)
        };

        // 1. Seed AddressBookEntry & RecentEntry without MAC
        let peer_fp = "1122334455667788";
        assert!(
            call(
                1,
                "library.upsertAddressBook",
                json!({
                    "id": "ab-wol",
                    "addr": "127.0.0.1:21190",
                    "fingerprint": peer_fp,
                    "alias": "Sleeping Workstation",
                    "platform": "windows"
                })
            )
            .ok
        );
        assert!(
            call(
                2,
                "library.addRecent",
                json!({
                    "addr": "127.0.0.1:21190",
                    "fingerprint": peer_fp,
                    "name": "Sleeping Workstation",
                    "platform": "windows",
                    "lastConnected": 1_700_000_000_000u64
                })
            )
            .ok
        );

        // 2. Peer advertises beacon with MAC -> router auto-learns & persists MAC into book & recents
        let peer_lan = LanDiscoveryService::start(LanDiscoveryOptions {
            bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
            multicast_v4: None,
            broadcast_targets: vec![router.lan.local_addr()],
            beacon_interval_ms: 60_000,
            peer_ttl_ms: 5_000,
            local_fingerprint: Some(peer_fp.to_string()),
            beacon: Some(
                BeaconIdentity::new(
                    peer_fp,
                    "Sleeping Workstation",
                    Platform::Windows,
                    21190,
                    vec!["127.0.0.1:21190".to_string()],
                )
                .with_mac(Some("a0:b1:c2:d3:e4:f5".to_string())),
            ),
        })
        .expect("start peer lan");
        peer_lan.announce_now();

        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let book = call(3, "library.listAddressBook", json!({})).result.unwrap();
                let recents = call(4, "library.listRecents", json!({})).result.unwrap();
                if book[0]["mac"] == json!("A0:B1:C2:D3:E4:F5")
                    && recents[0]["mac"] == json!("A0:B1:C2:D3:E4:F5")
                {
                    break;
                }
                peer_lan.announce_now();
                tokio::time::sleep(Duration::from_millis(40)).await;
            }
        })
        .await
        .expect("router auto-learns peer MAC into address book and recents");
        peer_lan.shutdown();

        // 3. wake_on_lan rejects invalid MAC cleanly and delivers 102-byte Magic Packet for valid MAC
        let bad_wol = call(5, "wake_on_lan", json!({ "mac": "00:00:00:00:00:00" }));
        assert!(bad_wol.ok);
        assert_eq!(bad_wol.result.as_ref().unwrap()["ok"], json!(false));

        let rx = std::net::UdpSocket::bind("127.0.0.1:0").expect("bind loopback udp");
        rx.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
        let rx_port = rx.local_addr().unwrap().port();

        let ok_wol = call(
            6,
            "wake_on_lan",
            json!({
                "mac": "a0-b1-c2-d3-e4-f5",
                "broadcastAddr": "127.0.0.1",
                "port": rx_port
            }),
        );
        assert!(ok_wol.ok);
        assert_eq!(ok_wol.result.as_ref().unwrap()["ok"], json!(true));
        assert_eq!(
            ok_wol.result.as_ref().unwrap()["mac"],
            json!("A0:B1:C2:D3:E4:F5")
        );

        let mut pkt = [0u8; 256];
        let (n, _) = rx.recv_from(&mut pkt).expect("receive magic packet via IPC");
        assert_eq!(n, iwr_lan::MAGIC_PACKET_BYTES);
        assert_eq!(
            &pkt[..n],
            &iwr_lan::build_magic_packet([0xA0, 0xB1, 0xC2, 0xD3, 0xE4, 0xF5])
        );

        router.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn settings_relay_url_and_token_update_share_link_and_keep_token_in_secrets_json() {
        let dir = temp_ipc_dir("ipc-relay-share-link");
        let router = IpcRouter::start(
            IpcRouterConfig {
                data_dir: dir.clone(),
                port_override: Some(0),
                lan_bind_port: 0,
                download_dir: dir.join("dl"),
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

        let call = |id: u64, method: &str, params: Value| -> IpcResponse {
            router.handle_rpc_json(
                "main",
                &json!({
                    "id": id,
                    "method": method,
                    "params": params,
                })
                .to_string(),
            )
        };

        // Invalid relay URL is rejected without mutating settings.
        let bad_res = call(
            1,
            "settings.update",
            json!({ "relayUrl": "http://relay.example.com:21121" }),
        );
        assert!(!bad_res.ok);

        let upd = call(
            2,
            "settings.update",
            json!({
                "relayUrl": "WSS://Relay.Example.COM:21121/",
                "relayToken": "super-secret-relay-token"
            }),
        );
        assert!(upd.ok, "{:?}", upd.error);
        let s1 = upd.result.unwrap();
        assert_eq!(s1["relayUrl"], json!("wss://relay.example.com:21121"));
        assert_eq!(s1["relayToken"], json!("super-secret-relay-token"));

        // Verify relayToken is NOT written to settings.json on disk, only secrets.json!
        let settings_disk = fs::read_to_string(dir.join("settings.json")).unwrap();
        assert!(
            !settings_disk.contains("super-secret-relay-token"),
            "relayToken must not leak into settings.json"
        );
        let secrets_disk = fs::read_to_string(dir.join("secrets.json")).unwrap();
        assert!(secrets_disk.contains("super-secret-relay-token"));

        let st = router.listen_status();
        let expected_relay_ep = format!(
            "wss://relay.example.com:21121/iwr-relay/connect?fp={}",
            st.fingerprint
        );
        assert_eq!(st.relay_url.as_deref(), Some(expected_relay_ep.as_str()));
        assert!(st.addrs.contains(&expected_relay_ep));

        let share_res = call(3, "host.shareLink", json!({ "includePassword": true }));
        assert!(share_res.ok, "{:?}", share_res.error);
        let link_str = share_res.result.unwrap()["link"]
            .as_str()
            .unwrap()
            .to_string();
        let parsed = iwr_protocol::parse_connect_link(&link_str).expect("parse generated shareLink");
        assert_eq!(parsed.relay.as_deref(), Some(expected_relay_ep.as_str()));
        assert_eq!(parsed.fingerprint.as_deref(), Some(st.fingerprint.as_str()));

        // Clearing relayUrl removes relay from listenStatus and shareLink.
        let cleared = call(4, "settings.update", json!({ "relayUrl": "", "relayToken": "" }));
        assert!(cleared.ok, "{:?}", cleared.error);
        assert!(router.listen_status().relay_url.is_none());
        let share_after_clear = call(5, "host.shareLink", json!({ "includePassword": false }))
            .result
            .unwrap()["link"]
            .as_str()
            .unwrap()
            .to_string();
        let parsed_after = iwr_protocol::parse_connect_link(&share_after_clear).unwrap();
        assert!(parsed_after.relay.is_none());

        router.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn viewer_report_target_syncs_and_clears_host_outbound_targets() {
        let dir = temp_ipc_dir("outbound-targets");
        let router = IpcRouter::start(
            IpcRouterConfig {
                data_dir: dir.clone(),
                port_override: Some(0),
                lan_bind_port: 0,
                download_dir: dir.join("downloads"),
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

        let host = router.current_host().expect("host running");
        assert_eq!(router.fingerprint(), router.listen_status().fingerprint);
        assert!(host.outbound_targets().is_empty());

        let call_as = |wv: &str, id: u64, method: &str, params: Value| -> IpcResponse {
            let payload = json!({ "id": id, "method": method, "params": params }).to_string();
            router.handle_rpc_json(wv, &payload)
        };

        // 1. Desktop control viewer reports target -> synced lowercase to HostRuntime::outbound_targets
        assert!(
            call_as(
                "viewer-1",
                1,
                "viewer.reportTarget",
                json!({ "fingerprint": "AABBCCDD11223344", "mode": "control" }),
            )
            .ok
        );
        assert_eq!(host.outbound_targets(), vec!["aabbccdd11223344".to_string()]);

        // 2. View mode also registers target; File & Terminal must NOT register targets
        assert!(
            call_as(
                "viewer-2",
                2,
                "viewer.reportTarget",
                json!({ "fingerprint": "5566778899aabbcc", "mode": "view" }),
            )
            .ok
        );
        assert!(
            call_as(
                "viewer-3",
                3,
                "viewer.reportTarget",
                json!({ "fingerprint": "deadbeef01020304", "mode": "file" }),
            )
            .ok
        );
        assert!(
            call_as(
                "viewer-4",
                4,
                "viewer.reportTarget",
                json!({ "fingerprint": "01020304deadbeef", "mode": "terminal" }),
            )
            .ok
        );
        assert_eq!(
            host.outbound_targets(),
            vec![
                "5566778899aabbcc".to_string(),
                "aabbccdd11223344".to_string(),
            ]
        );

        // 3. Clearing via viewer.reportTarget(null) removes viewer-1 immediately
        assert!(
            call_as(
                "viewer-1",
                5,
                "viewer.reportTarget",
                json!({ "fingerprint": null }),
            )
            .ok
        );
        assert_eq!(host.outbound_targets(), vec!["5566778899aabbcc".to_string()]);

        // 4. Unconditional window close cleanup (window.close / clear_outbound_viewer_for_webview) leaves zero stale locks
        assert!(call_as("viewer-2", 6, "window.close", json!({})).ok);
        assert!(host.outbound_targets().is_empty());

        // 5. Simulate crashed viewer window torn down via WindowManager::close_by_window_id -> clear_outbound_viewer_for_webview
        assert!(
            call_as(
                "viewer-crash",
                7,
                "viewer.reportTarget",
                json!({ "fingerprint": "cafebabe12345678", "mode": "control" }),
            )
            .ok
        );
        assert_eq!(host.outbound_targets(), vec!["cafebabe12345678".to_string()]);
        router.clear_outbound_viewer_for_webview("viewer-crash");
        assert!(host.outbound_targets().is_empty());

        // 6. Invalid fingerprint rejected cleanly
        assert!(
            !call_as(
                "viewer-bad",
                8,
                "viewer.reportTarget",
                json!({ "fingerprint": "not-valid-fp", "mode": "control" }),
            )
            .ok
        );

        router.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn viewer_set_shortcut_grab_state_dispatches_ui_cmd_and_persists_setting_default() {
        let dir = temp_ipc_dir("shortcut-grab-ipc");
        let dl_dir = dir.join("downloads");
        fs::create_dir_all(&dl_dir).unwrap();
        let cfg = IpcRouterConfig {
            data_dir: dir.clone(),
            port_override: Some(0),
            lan_bind_port: 0,
            download_dir: dl_dir,
            initial_deep_link: None,
            auto_accept: false,
            fake_vdd: true,
            fake_windows: true,
            fake_capture: true,
            fake_input_log: None,
            fake_clipboard: true,
            manage_os_autostart: false,
        };
        let emitted: Arc<Mutex<Vec<DesktopUiCmd>>> = Arc::new(Mutex::new(Vec::new()));
        let emitted_cb = emitted.clone();
        let ui_cb: UiCommandCallback = Arc::new(move |cmd| {
            emitted_cb.lock().unwrap().push(cmd);
        });
        let router = IpcRouter::start(cfg, None, Some(ui_cb)).expect("start router");

        // Default shortcutGrabEnabled must be true
        let settings_res = router.handle_rpc_json(
            "viewer-sg",
            &json!({ "id": 1, "method": "settings.get", "params": {} }).to_string(),
        );
        assert!(settings_res.ok);
        assert_eq!(
            settings_res.result.unwrap()["viewer"]["shortcutGrabEnabled"],
            json!(true)
        );

        let grab_res = router.handle_rpc_json(
            "viewer-sg",
            &json!({
                "id": 2,
                "method": "viewer.setShortcutGrabState",
                "params": {
                    "enabled": true,
                    "captureEligible": true,
                    "pausedByEscape": false,
                }
            })
            .to_string(),
        );
        assert!(grab_res.ok, "{:?}", grab_res.error);
        let cmds = emitted.lock().unwrap();
        assert!(cmds.contains(&DesktopUiCmd::UpdateViewerShortcutGrab {
            webview_id: "viewer-sg".to_string(),
            enabled: Some(true),
            capture_eligible: Some(true),
            paused_by_escape: Some(false),
        }));
        drop(cmds);

        router.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }
}
