use std::collections::{BTreeMap, HashMap, HashSet};
use std::io;
use std::net::{IpAddr, SocketAddr, TcpListener as StdTcpListener};
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use futures_util::{SinkExt, StreamExt};
use iwr_capture::{
    compute_frame_hash64, create_capture_backend, encode_jpeg_frame_with_hash, encode_lossless_png,
    encode_png_frame_with_hash, jpeg_quality_for_settings, streaming_jpeg_quality,
    target_fps_for_settings, CaptureBackend, CaptureFrameStatus, NativeCaptureOutcome,
    NativePixelFrame, RawRgbaFrame, RemoteCursorShape, TiledStreamEncoder,
};
use iwr_input::{
    create_input_backend, DisplayBounds, FakeInputBackend, InputBackend, RecordedInputOp,
    TrackedInputDispatcher,
};
use iwr_lan::{enumerate_host_addrs, BeaconIdentity, LanBeacon};
use iwr_protocol::{
    compute_transcript_hash, decode_base64_fixed, decode_json_slice, derive_session_keys,
    encode_base64, encode_json_vec, is_valid_clipboard_image_id, normalize_fingerprint,
    x25519_diffie_hellman,
    x25519_keypair, AuthFailReason, AuthMethod, AutoLockPolicy, ClientViewportInfo,
    ClipboardImageChunkHeader, ClipboardImageMime, CodecPreference, CtlHello, DirectControlMsg,
    DirectionalCipher, DisplayInfo, FileChunkHeader, HelloAuthParams, HelloClientInfo,
    HelloHostInfo, HostCapabilities, HostHello, HostHelloTag, HostInfoPayload, IdentityKeypair,
    InputEvent, NoticeLevel, PenPhase, Permissions, Platform, PrivacyCurtainPolicy, QualitySettings,
    ScreenshotChunkHeader, SessionMode, SpecialAction, TempPasswordPolicy, TerminalDataHeader,
    VideoFrameHeader, VirtualDisplayAction, VirtualDisplayClarity, VirtualDisplayDriver,
    VirtualDisplayPreset, WindowWorkbenchAction, CHAN_CLIPBOARD_IMAGE, CHAN_CONTROL, CHAN_FILE,
    CHAN_INPUT, CHAN_SCREENSHOT, CHAN_TERMINAL, CLIPBOARD_IMAGE_MAX_BYTES,
    CLIPBOARD_IMAGE_MAX_CHUNKS, CLIPBOARD_IMAGE_SLICE_BYTES, FILE_CHUNK_BYTES,
    FILE_DOWNLOAD_WINDOW_BYTES, MAX_INFLIGHT_VIDEO_FRAMES, PBKDF2_ITERATIONS, PROTOCOL_VERSION,
    SCREENSHOT_MAX_BYTES, SCREENSHOT_SLICE_BYTES,
};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio::net::{TcpListener as TokioTcpListener, TcpStream};
use tokio::sync::{broadcast, mpsc, oneshot, watch, Notify, Semaphore};
use tokio::task::JoinSet;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::http::StatusCode;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{accept_hdr_async_with_config, WebSocketStream};

use crate::abr::AbrController;
use crate::audio_hub::AudioHub;
use crate::auth::{random_bytes_16, AuthManager, PasswordOutcome, APPROVAL_TIMEOUT};
use crate::auth_dialog::{
    display_intersects_dialog, execute_auth_dialog_action, poll_auth_dialog_step,
    AuthDialogActionContext, AuthDialogActionRequest, AuthDialogManager, AuthDialogPollContext,
    DetectedAuthDialog, SessionAuthDialogTracker,
};
use crate::clipboard::ClipboardManager;
use crate::clipboard_wire::{encode_clipboard_image_stream, send_encoded_clipboard_image};
use crate::diag_log::DiagnosticLogger;
use crate::files::{self, FileTransferManager, PreparedDownload, SessionFileState};
use crate::h264_session::{H264SessionDriver, H264StepOutcome, H264StepRequest};
use crate::outbound::{
    run_ws_writer, AudioOutboundQueue, BulkOutboundItem, CtrlOutboundItem, OutboundChannels,
};
use crate::privacy_curtain::{
    collect_session_privacy_context, evaluate_auto_privacy, is_recent_genuine_local_input,
    raw_os_hid_idle_secs, PrivacyCurtainManager, RemoteInputTracker, SessionAuthKind,
};
use crate::relay_connector::{run_host_relay_connector, RelayConnectorTarget};
use crate::resume::{ResumeStore, ResumedPrivacyState, SessionEndAction};
use crate::screen_lock::{
    is_lock_screen_reachable, is_windows_service_running, should_auto_lock_with_context,
    AutoLockContext, ScreenLockController, ScreenLockStatus,
};
use crate::snug_bridge::{
    compute_snug_poll_plan, detect_snug_companion_with_override, ensure_snug_companion_running,
    is_snug_class_compatible, is_snug_display, is_snug_display_mode_settled, is_snug_installed,
    is_snug_running, load_snug_configured_screens, pick_best_snug_display,
    request_snug_graceful_teardown, score_snug_display_match,
    snug_config_expects_compatible_display, ClientViewport, MacosDockAutoHideGuard,
    SnugConfiguredScreen, SnugControllerSnapshot, SnugObservationSnapshot, SnugObservationWriter,
    SnugPollInput,
};
use crate::terminal::{SessionTerminalState, TerminalOpenRequest, TerminalOutbound};
use crate::virtual_display::{
    crop_rgba_frame, preset_dimensions, VdHostDiagnostics, VirtualDisplayError,
    VirtualDisplayManager, VirtualViewportCrop,
};
use crate::window_restore::{VisualSessionHealerGuard, WindowRestoreManager};
use crate::workbench::WorkbenchManager;
use crate::{
    ActiveHostSession, HostConfigPatch, HostRuntimeEvent, HostServerConfig, PasswordSnapshot,
    VirtualDisplayStatus,
};

const HEALTHZ_JSON: &str = r#"{"ok":true,"proto":3}"#;
const NOT_FOUND_JSON: &str = r#"{"ok":false,"error":"not_found"}"#;
const MAX_CONCURRENT_TCP_CONNECTIONS: usize = 64;
const MAX_CONCURRENT_PRE_AUTH_PBKDF2: usize = 8;
pub(crate) const PRE_AUTH_MAX_FRAME_BYTES: usize = 64 * 1024;
const MAX_INFLIGHT_CAPTURE_SHOTS_PER_SESSION: usize = 2;

static SESSION_SEQ: AtomicU64 = AtomicU64::new(1);

pub(crate) fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[derive(Clone)]
struct MutableHostConfig {
    device_name: String,
    allow_incoming: bool,
    lan_discovery: bool,
    accept_password: bool,
    accept_approve: bool,
    default_permissions: Permissions,
    quality: QualitySettings,
    share_audio: bool,
    clipboard_sync: bool,
    temp_password_policy: TempPasswordPolicy,
    auto_accept: bool,
    auto_lock_on_disconnect: AutoLockPolicy,
    allow_remote_unlock: bool,
    relay_url: Option<String>,
    relay_token: Option<String>,
}

#[derive(Clone)]
struct DownloadFlowState {
    inflight: Arc<AtomicU64>,
    ack_notify: Arc<Notify>,
    cancelled: Arc<AtomicBool>,
}

async fn wait_watch_true(rx: &mut watch::Receiver<bool>) {
    if *rx.borrow_and_update() {
        return;
    }
    while rx.changed().await.is_ok() {
        if *rx.borrow_and_update() {
            return;
        }
    }
}

fn is_display_id_virtual(displays: &[DisplayInfo], display_id: &str) -> bool {
    !display_id.is_empty()
        && displays
            .iter()
            .any(|d| d.id == display_id && (is_snug_display(d) || d.is_virtual == Some(true)))
}

struct LiveSessionRecord {
    summary: ActiveHostSession,
    ctrl_tx: mpsc::UnboundedSender<CtrlOutboundItem>,
    kick_tx: watch::Sender<bool>,
    explicit_disconnect: bool,
    authenticated: bool,
    permissions: Permissions,
    active_display_id: String,
    active_display_is_virtual: bool,
    wants_virtual_display: bool,
    viewport: Option<ClientViewport>,
    auth_kind: SessionAuthKind,
    unattended_curtain_activated: bool,
    local_emergency_exit_triggered: bool,
    _healer_guard: Option<VisualSessionHealerGuard>,
}

#[derive(Debug, Clone)]
struct DeferredVirtualDisplaySpec {
    width: Option<u32>,
    height: Option<u32>,
    scale_factor: Option<f64>,
    preset: Option<VirtualDisplayPreset>,
    clarity: Option<VirtualDisplayClarity>,
}

pub(crate) struct SharedHostState {
    pub bound_port: u16,
    pub identity: IdentityKeypair,
    pub fingerprint: String,
    config: RwLock<MutableHostConfig>,
    relay_target_tx: watch::Sender<RelayConnectorTarget>,
    quality_tx: watch::Sender<QualitySettings>,
    share_audio_tx: watch::Sender<bool>,
    pub audio_hub: Arc<AudioHub>,
    pub auth: Arc<AuthManager>,
    pre_auth_pbkdf2_sem: Arc<Semaphore>,
    pub resume_store: Arc<ResumeStore>,
    pub drop_auto_lock_grace: Duration,
    pub capture: Arc<dyn CaptureBackend>,
    pub cached_displays: RwLock<Vec<DisplayInfo>>,
    pub input_dispatcher: Arc<TrackedInputDispatcher>,
    pub remote_input: Arc<RemoteInputTracker>,
    pub fake_input: Option<Arc<FakeInputBackend>>,
    pub virtual_display: Arc<VirtualDisplayManager>,
    privacy_curtain: OnceCellCurtain,
    pub screen_lock: Arc<ScreenLockController>,
    pub auth_dialog: Arc<AuthDialogManager>,
    keep_awake_sync_lock: Mutex<()>,
    was_locked_on_connect: AtomicBool,
    pending_temp_pw_rotate_on_control_idle: AtomicBool,
    deferred_virtual_displays: Mutex<HashMap<String, DeferredVirtualDisplaySpec>>,
    #[cfg(test)]
    defer_windows_vd_on_lock_override: AtomicBool,
    #[cfg_attr(not(windows), allow(dead_code))]
    uipi_notice_sent: AtomicBool,
    #[cfg(windows)]
    uipi_fallback_token: Mutex<Option<String>>,
    #[cfg(windows)]
    uipi_token_last_registered: Mutex<Option<Instant>>,
    pub workbench: Arc<WorkbenchManager>,
    pub window_restore: Arc<WindowRestoreManager>,
    pub files: Arc<FileTransferManager>,
    pub clipboard: Arc<ClipboardManager>,
    pub diag_log: Arc<DiagnosticLogger>,
    pub snug_writer: SnugObservationWriter,
    pub dock_autohide: MacosDockAutoHideGuard,
    dock_restore_retry_running: AtomicBool,
    self_weak: std::sync::OnceLock<std::sync::Weak<SharedHostState>>,
    snug_sync_lock: Mutex<()>,
    pub fake_vdd: bool,
    pub fake_capture: bool,
    pub fake_snug_companion: bool,
    pub simulated_text_focus: RwLock<Option<crate::text_focus::TextFocusProbeResult>>,
    outbound_targets: RwLock<HashSet<String>>,
    sessions: Mutex<BTreeMap<String, LiveSessionRecord>>,
    pub events_tx: broadcast::Sender<HostRuntimeEvent>,
    shutdown_once: AtomicBool,
    shutdown_tx: watch::Sender<bool>,
    shutdown_rx: watch::Receiver<bool>,
}

struct OnceCellCurtain {
    inner: RwLock<Option<Arc<PrivacyCurtainManager>>>,
}

impl OnceCellCurtain {
    fn new() -> Self {
        Self {
            inner: RwLock::new(None),
        }
    }

    fn set(&self, mgr: Arc<PrivacyCurtainManager>) {
        let mut guard = self.inner.write().unwrap_or_else(|e| e.into_inner());
        *guard = Some(mgr);
    }

    fn get(&self) -> Arc<PrivacyCurtainManager> {
        if let Some(mgr) = self.inner.read().unwrap_or_else(|e| e.into_inner()).as_ref() {
            return Arc::clone(mgr);
        }
        eprintln!("[iwr-host] PrivacyCurtainManager accessed before initialization; using simulated fallback");
        Arc::new(PrivacyCurtainManager::new(true, Arc::new(|| {})))
    }
}

impl SharedHostState {
    pub fn emit_event(&self, event: HostRuntimeEvent) {
        let _ = self.events_tx.send(event);
    }

    pub fn cached_displays(&self) -> Vec<DisplayInfo> {
        self.cached_displays
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn refresh_displays_blocking(&self) -> Vec<DisplayInfo> {
        let fresh = self.capture.refresh_displays();
        *self
            .cached_displays
            .write()
            .unwrap_or_else(|e| e.into_inner()) = fresh.clone();
        fresh
    }

    pub fn advertised_displays(&self, raw_displays: &[DisplayInfo]) -> Vec<DisplayInfo> {
        let mut out = raw_displays.to_vec();
        self.virtual_display.apply_crop_overlay(&mut out);
        out
    }

    pub fn apply_crop_to_display_bounds(
        bounds: DisplayBounds,
        crop: VirtualViewportCrop,
        scale_factor: f64,
        platform: Platform,
    ) -> DisplayBounds {
        match platform {
            Platform::Macos => {
                let scale = if scale_factor.is_finite() {
                    scale_factor.clamp(1.0, 4.0)
                } else {
                    1.0
                };
                DisplayBounds {
                    x: bounds.x.saturating_add((f64::from(crop.offset_x) / scale).round() as i32),
                    y: bounds.y.saturating_add((f64::from(crop.offset_y) / scale).round() as i32),
                    width: ((f64::from(crop.width) / scale).round() as i32).max(1),
                    height: ((f64::from(crop.height) / scale).round() as i32).max(1),
                }
            }
            _ => DisplayBounds {
                x: bounds
                    .x
                    .saturating_add(i32::try_from(crop.offset_x).unwrap_or(0)),
                y: bounds
                    .y
                    .saturating_add(i32::try_from(crop.offset_y).unwrap_or(0)),
                width: i32::try_from(crop.width).unwrap_or(i32::MAX).max(1),
                height: i32::try_from(crop.height).unwrap_or(i32::MAX).max(1),
            },
        }
    }

    pub fn resolve_workbench_bounds(
        &self,
        active_id: &str,
        displays: &[DisplayInfo],
    ) -> (DisplayBounds, bool) {
        let platform = Platform::current();
        let target = displays
            .iter()
            .find(|d| d.id == active_id)
            .or_else(|| displays.first());
        let Some(d) = target else {
            return (DisplayBounds::new(0, 0, 1280, 720), false);
        };
        let mut bounds = DisplayBounds::from_display_info_for_platform(d, platform);
        let crop = self.virtual_display.crop_for_display(&d.id);
        if let Some(c) = crop {
            bounds = Self::apply_crop_to_display_bounds(bounds, c, d.scale_factor, platform);
        }
        let is_virt_or_cropped =
            d.is_virtual == Some(true) || is_snug_display(d) || crop.is_some();
        (bounds, is_virt_or_cropped)
    }

    #[cfg(test)]
    pub fn resolve_input_bounds(&self, active_id: &str) -> (DisplayBounds, DisplayBounds) {
        let (active, virtual_bounds, _) = self.resolve_input_bounds_with_clamp(active_id);
        (active, virtual_bounds)
    }

    pub fn resolve_input_bounds_with_clamp(
        &self,
        active_id: &str,
    ) -> (DisplayBounds, DisplayBounds, Option<DisplayBounds>) {
        let displays = self
            .cached_displays
            .read()
            .unwrap_or_else(|e| e.into_inner());
        let platform = Platform::current();
        let mut min_x = i64::MAX;
        let mut min_y = i64::MAX;
        let mut max_x = i64::MIN;
        let mut max_y = i64::MIN;
        let mut active: Option<(DisplayBounds, bool, bool, bool)> = None;
        let mut primary: Option<(DisplayBounds, bool, bool, bool)> = None;
        let mut first: Option<(DisplayBounds, bool, bool, bool)> = None;

        for d in displays.iter() {
            let b = DisplayBounds::from_display_info_for_platform(d, platform);
            let is_virt = d.is_virtual == Some(true);
            min_x = min_x.min(i64::from(b.x));
            min_y = min_y.min(i64::from(b.y));
            max_x = max_x.max(i64::from(b.x) + i64::from(b.width.max(0)));
            max_y = max_y.max(i64::from(b.y) + i64::from(b.height.max(0)));
            let crop = self.virtual_display.crop_for_display(&d.id);
            let cropped_b = match crop {
                Some(c) => Self::apply_crop_to_display_bounds(b, c, d.scale_factor, platform),
                None => b,
            };
            let has_crop = crop.is_some();
            if first.is_none() {
                first = Some((cropped_b, is_virt, d.primary, has_crop));
            }
            if d.primary && primary.is_none() {
                primary = Some((cropped_b, is_virt, d.primary, has_crop));
            }
            if d.id == active_id && active.is_none() {
                active = Some((cropped_b, is_virt, d.primary, has_crop));
            }
        }

        let virtual_bounds = if displays.is_empty() {
            DisplayBounds::default()
        } else {
            DisplayBounds {
                x: min_x.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32,
                y: min_y.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32,
                width: (max_x - min_x).clamp(0, i64::from(i32::MAX)) as i32,
                height: (max_y - min_y).clamp(0, i64::from(i32::MAX)) as i32,
            }
        };
        let (active_bounds, is_virt, is_primary, has_crop) = active
            .or(primary)
            .or(first)
            .unwrap_or((DisplayBounds::new(0, 0, 1280, 720), false, true, false));
        let clamp_bounds = if has_crop || (displays.len() > 1 && (is_virt || !is_primary)) {
            Some(active_bounds)
        } else {
            None
        };
        (active_bounds, virtual_bounds, clamp_bounds)
    }

    pub fn virtual_display_status(&self) -> VirtualDisplayStatus {
        let curtain = self.privacy_curtain.get();
        let curtain_active = curtain.is_active();
        let curtain_policy = curtain.policy();
        let curtain_auto_enabled = curtain_policy != PrivacyCurtainPolicy::Off;
        let curtain_supported = curtain.is_supported();
        let (supported, driver, max_displays, displays) = self.virtual_display.status_snapshot();
        VirtualDisplayStatus {
            supported,
            driver,
            max_displays,
            displays,
            privacy_curtain: curtain_active,
            privacy_curtain_enabled: curtain_auto_enabled,
            privacy_curtain_supported: curtain_supported,
            privacy_curtain_policy: curtain_policy,
        }
    }

    pub fn probe_virtual_display(&self) -> (VirtualDisplayStatus, VdHostDiagnostics) {
        let prev = self.virtual_display_status();
        self.refresh_displays_blocking();
        let diag = self.virtual_display.probe_setup_diagnostics();
        let next = self.virtual_display_status();
        if prev != next {
            self.emit_event(HostRuntimeEvent::VirtualDisplayChanged {
                status: next.clone(),
            });
        }
        (next, diag)
    }

    pub fn list_sessions(&self) -> Vec<ActiveHostSession> {
        let guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        guard.values().map(|r| r.summary.clone()).collect()
    }

    pub fn set_outbound_targets<I, S>(&self, targets: I)
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let normalized: HashSet<String> = targets
            .into_iter()
            .filter_map(|s| normalize_fingerprint(s.as_ref()))
            .collect();
        let mut guard = self
            .outbound_targets
            .write()
            .unwrap_or_else(|e| e.into_inner());
        *guard = normalized;
    }

    pub fn outbound_targets(&self) -> Vec<String> {
        let guard = self
            .outbound_targets
            .read()
            .unwrap_or_else(|e| e.into_inner());
        let mut out: Vec<String> = guard.iter().cloned().collect();
        out.sort();
        out
    }

    /// Evaluates the reciprocal-control and self-connection loop guard for an inbound
    /// desktop-screen session (`Control` or `View`). `File` and `Terminal` sessions
    /// and legacy/web/mobile controllers omitting `host_fingerprint` are always allowed.
    fn check_loop_guard(
        &self,
        client_info: &HelloClientInfo,
        mode: SessionMode,
    ) -> Option<AuthFailReason> {
        if !mode.is_desktop_screen() {
            return None;
        }
        let peer_host_fp = client_info.normalized_host_fingerprint()?;
        if peer_host_fp == self.fingerprint.to_ascii_lowercase() {
            return Some(effective_loop_guard_fail_reason(
                AuthFailReason::SelfConnection,
                client_info,
            ));
        }
        let outbound = self
            .outbound_targets
            .read()
            .unwrap_or_else(|e| e.into_inner());
        if outbound.contains(&peer_host_fp) {
            return Some(effective_loop_guard_fail_reason(
                AuthFailReason::ReciprocalControl,
                client_info,
            ));
        }
        None
    }

    pub fn subscribe_shutdown(&self) -> watch::Receiver<bool> {
        self.shutdown_rx.clone()
    }

    pub fn subscribe_quality(&self) -> watch::Receiver<QualitySettings> {
        self.quality_tx.subscribe()
    }

    pub fn subscribe_share_audio(&self) -> watch::Receiver<bool> {
        self.share_audio_tx.subscribe()
    }

    pub fn is_share_audio_enabled(&self) -> bool {
        self.config
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .share_audio
    }

    pub fn privacy_curtain(&self) -> Arc<PrivacyCurtainManager> {
        self.privacy_curtain.get()
    }

    pub fn is_shutting_down(&self) -> bool {
        *self.shutdown_rx.borrow()
    }

    pub fn is_clipboard_sync_enabled(&self) -> bool {
        self.config
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clipboard_sync
    }

    pub fn has_clipboard_session(&self) -> bool {
        let guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .values()
            .any(|r| r.authenticated && r.permissions.clipboard)
    }

    pub fn has_active_desktop_sessions(&self) -> bool {
        let guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        guard.values().any(|r| {
            r.authenticated && matches!(r.summary.mode, SessionMode::Control | SessionMode::View)
        })
    }

    pub fn has_active_control_sessions(&self) -> bool {
        let guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        guard.values().any(|r| {
            r.authenticated && r.summary.mode == SessionMode::Control && r.permissions.control
        })
    }

    fn any_other_session_on_virtual_display(
        &self,
        exclude_session_id: &str,
        displays: &[DisplayInfo],
    ) -> bool {
        let guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        guard.iter().any(|(sid, r)| {
            r.authenticated
                && sid != exclude_session_id
                && displays.iter().any(|d| {
                    d.id == r.active_display_id
                        && (d.is_virtual == Some(true) || is_snug_display(d))
                })
        })
    }

    pub fn wake_display(&self) {
        self.remote_input.note_remote_input();
        self.screen_lock.wake_display();
    }

    pub fn is_display_asleep(&self) -> bool {
        self.screen_lock.is_display_asleep()
    }

    pub fn was_locked_on_connect(&self) -> bool {
        self.was_locked_on_connect.load(Ordering::Acquire)
    }

    pub(crate) fn sync_session_keep_awake_blocking(&self) {
        let _guard = self
            .keep_awake_sync_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let active = !self.is_shutting_down() && self.has_active_desktop_sessions();
        self.screen_lock.set_session_keep_awake(active);
        self.sync_win32_uipi_fallback_token_locked(false);
    }

    #[cfg(windows)]
    fn generate_uipi_control_token() -> String {
        use rand::RngCore;
        let mut bytes = [0u8; 32];
        rand::rngs::OsRng.fill_bytes(&mut bytes);
        let mut hex = String::with_capacity(64);
        for b in bytes {
            use std::fmt::Write;
            let _ = write!(&mut hex, "{b:02x}");
        }
        hex
    }

    #[cfg(windows)]
    fn has_active_authenticated_control_sessions(&self) -> bool {
        if self.is_shutting_down() {
            return false;
        }
        let guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        guard.values().any(|r| {
            r.authenticated && r.summary.mode == SessionMode::Control && r.permissions.control
        })
    }

    /// Synchronizes the host-issued control-session token used to authorize SYSTEM
    /// `--winlogon-worker` UIPI fallback input when an authenticated Control session is active.
    #[cfg(windows)]
    fn sync_win32_uipi_fallback_token_locked(&self, only_if_refresh_due: bool) {
        const TOKEN_TTL_MS: u64 = 90_000;
        const TOKEN_REFRESH_INTERVAL: Duration = Duration::from_secs(30);

        if self.fake_capture || self.fake_input.is_some() {
            return;
        }
        let has_control = self.has_active_authenticated_control_sessions();
        if has_control {
            let mut tok_guard = self
                .uipi_fallback_token
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let mut last_reg = self
                .uipi_token_last_registered
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let fresh_token = if tok_guard.is_none() {
                *tok_guard = Some(Self::generate_uipi_control_token());
                true
            } else {
                false
            };
            let refresh_due = last_reg
                .map(|t| t.elapsed() >= TOKEN_REFRESH_INTERVAL)
                .unwrap_or(true);
            if !fresh_token && only_if_refresh_due && !refresh_due {
                return;
            }
            if let Some(token) = tok_guard.clone() {
                iwr_input::win32::set_uipi_fallback_token(Some(token.clone()));
                if crate::screen_lock::register_service_control_token(&token, TOKEN_TTL_MS).is_ok()
                {
                    *last_reg = Some(Instant::now());
                }
            }
        } else {
            let had_token = {
                let mut tok_guard = self
                    .uipi_fallback_token
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                if let Some(mut old) = tok_guard.take() {
                    // SAFETY: Overwriting UTF-8 bytes with 0x00 preserves valid UTF-8 before dropping.
                    unsafe {
                        old.as_bytes_mut().fill(0);
                    }
                    old.clear();
                    true
                } else {
                    false
                }
            };
            *self
                .uipi_token_last_registered
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = None;
            self.uipi_notice_sent.store(false, Ordering::Release);
            iwr_input::win32::set_uipi_fallback_token(None);
            if had_token || !only_if_refresh_due {
                let _ = crate::screen_lock::clear_service_control_token();
            }
        }
    }

    #[cfg(not(windows))]
    fn sync_win32_uipi_fallback_token_locked(&self, _only_if_refresh_due: bool) {}

    pub(crate) fn refresh_win32_uipi_fallback_token_if_due(&self) {
        let _guard = self
            .keep_awake_sync_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        self.sync_win32_uipi_fallback_token_locked(true);
    }

    fn should_defer_windows_vd_on_lock(&self) -> bool {
        #[cfg(test)]
        if self.defer_windows_vd_on_lock_override.load(Ordering::Acquire) {
            return true;
        }
        cfg!(windows) && !self.fake_capture
    }

    fn set_deferred_virtual_display(&self, session_id: &str, spec: DeferredVirtualDisplaySpec) {
        self.deferred_virtual_displays
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(session_id.to_string(), spec);
    }

    fn take_deferred_virtual_display(&self, session_id: &str) -> Option<DeferredVirtualDisplaySpec> {
        self.deferred_virtual_displays
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(session_id)
    }

    fn clear_deferred_virtual_display(&self, session_id: &str) {
        self.deferred_virtual_displays
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(session_id);
    }

    fn acquire_visual_session_healer_guard(
        &self,
        authenticated: bool,
        mode: SessionMode,
    ) -> Option<VisualSessionHealerGuard> {
        (authenticated && matches!(mode, SessionMode::Control | SessionMode::View))
            .then(|| self.window_restore.acquire_visual_session_guard())
    }

    /// Atomically verifies the reciprocal-control / self-connection loop guard while
    /// holding `outbound_targets` and `sessions` locks together, then inserts the
    /// authenticated session record if allowed.
    #[allow(clippy::too_many_arguments)]
    fn try_upsert_authenticated_session_record(
        &self,
        summary: ActiveHostSession,
        ctrl_tx: mpsc::UnboundedSender<CtrlOutboundItem>,
        kick_tx: watch::Sender<bool>,
        permissions: Permissions,
        active_display_id: String,
        wants_virtual_display: bool,
        control_lock_update: Option<bool>,
        viewport: Option<ClientViewport>,
        auth_kind: SessionAuthKind,
        unattended_curtain_activated: bool,
        local_emergency_exit_triggered: bool,
    ) -> Result<(), AuthFailReason> {
        let active_display_is_virtual =
            is_display_id_virtual(&self.cached_displays(), &active_display_id);
        let (snapshot, became_clipboard_active, recorded_initial_lock, _replaced) = {
            let outbound = self
                .outbound_targets
                .read()
                .unwrap_or_else(|e| e.into_inner());
            let mut guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            if summary.mode.is_desktop_screen() {
                if let Some(peer_host_fp) = summary.controller.normalized_host_fingerprint() {
                    if peer_host_fp == self.fingerprint.to_ascii_lowercase() {
                        return Err(effective_loop_guard_fail_reason(
                            AuthFailReason::SelfConnection,
                            &summary.controller,
                        ));
                    }
                    if outbound.contains(&peer_host_fp) {
                        return Err(effective_loop_guard_fail_reason(
                            AuthFailReason::ReciprocalControl,
                            &summary.controller,
                        ));
                    }
                }
            }
            let had_clip = guard
                .values()
                .any(|r| r.authenticated && r.permissions.clipboard);
            let had_control = guard.values().any(|r| {
                r.authenticated
                    && r.summary.mode == SessionMode::Control
                    && r.permissions.control
            });
            let is_control_now = summary.mode == SessionMode::Control && permissions.control;
            let healer_guard = self.acquire_visual_session_healer_guard(true, summary.mode);
            let replaced = guard.insert(
                summary.session_id.clone(),
                LiveSessionRecord {
                    summary,
                    ctrl_tx,
                    kick_tx,
                    explicit_disconnect: false,
                    authenticated: true,
                    permissions,
                    active_display_id,
                    active_display_is_virtual,
                    wants_virtual_display,
                    viewport,
                    auth_kind,
                    unattended_curtain_activated,
                    local_emergency_exit_triggered,
                    _healer_guard: healer_guard,
                },
            );
            let has_clip_now = guard
                .values()
                .any(|r| r.authenticated && r.permissions.clipboard);
            let initial_lock = if is_control_now {
                match control_lock_update {
                    Some(true) => Some(true),
                    Some(false) if !had_control => Some(false),
                    _ => None,
                }
            } else {
                None
            };
            (
                guard.values().map(|r| r.summary.clone()).collect(),
                !had_clip && has_clip_now,
                initial_lock,
                replaced,
            )
        };
        if let Some(locked) = recorded_initial_lock {
            self.was_locked_on_connect.store(locked, Ordering::Release);
        }
        if became_clipboard_active && self.is_clipboard_sync_enabled() {
            self.clipboard.sync_baseline();
        }
        self.emit_event(HostRuntimeEvent::SessionsChanged { sessions: snapshot });
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn upsert_session_record(
        &self,
        summary: ActiveHostSession,
        ctrl_tx: mpsc::UnboundedSender<CtrlOutboundItem>,
        kick_tx: watch::Sender<bool>,
        authenticated: bool,
        permissions: Permissions,
        active_display_id: String,
        wants_virtual_display: bool,
        control_lock_update: Option<bool>,
        viewport: Option<ClientViewport>,
        auth_kind: SessionAuthKind,
        unattended_curtain_activated: bool,
        local_emergency_exit_triggered: bool,
    ) {
        let active_display_is_virtual =
            is_display_id_virtual(&self.cached_displays(), &active_display_id);
        let (snapshot, became_clipboard_active, recorded_initial_lock, _replaced) = {
            let mut guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            let had_clip = guard
                .values()
                .any(|r| r.authenticated && r.permissions.clipboard);
            let had_control = guard.values().any(|r| {
                r.authenticated
                    && r.summary.mode == SessionMode::Control
                    && r.permissions.control
            });
            let is_control_now =
                authenticated && summary.mode == SessionMode::Control && permissions.control;
            let healer_guard = self.acquire_visual_session_healer_guard(authenticated, summary.mode);
            let replaced = guard.insert(
                summary.session_id.clone(),
                LiveSessionRecord {
                    summary,
                    ctrl_tx,
                    kick_tx,
                    explicit_disconnect: false,
                    authenticated,
                    permissions,
                    active_display_id,
                    active_display_is_virtual,
                    wants_virtual_display,
                    viewport,
                    auth_kind,
                    unattended_curtain_activated,
                    local_emergency_exit_triggered,
                    _healer_guard: healer_guard,
                },
            );
            let has_clip_now = guard
                .values()
                .any(|r| r.authenticated && r.permissions.clipboard);
            let initial_lock = if is_control_now {
                match control_lock_update {
                    Some(true) => Some(true),
                    Some(false) if !had_control => Some(false),
                    _ => None,
                }
            } else {
                None
            };
            (
                guard.values().map(|r| r.summary.clone()).collect(),
                !had_clip && has_clip_now,
                initial_lock,
                replaced,
            )
        };
        if let Some(locked) = recorded_initial_lock {
            self.was_locked_on_connect.store(locked, Ordering::Release);
        }
        if became_clipboard_active && self.is_clipboard_sync_enabled() {
            self.clipboard.sync_baseline();
        }
        self.emit_event(HostRuntimeEvent::SessionsChanged { sessions: snapshot });
    }

    fn set_session_active_display(&self, session_id: &str, display_id: String) {
        let active_display_is_virtual =
            is_display_id_virtual(&self.cached_displays(), &display_id);
        let mut guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(rec) = guard.get_mut(session_id) {
            rec.active_display_id = display_id;
            rec.active_display_is_virtual = active_display_is_virtual;
        }
    }

    fn set_session_wants_virtual_display(&self, session_id: &str, wants: bool) {
        let mut guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(rec) = guard.get_mut(session_id) {
            rec.wants_virtual_display = wants;
        }
    }

    fn has_active_control_session_wanting_virtual_display(&self) -> bool {
        if self.is_shutting_down() {
            return false;
        }
        let guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        guard.values().any(|r| {
            r.authenticated
                && r.summary.mode == SessionMode::Control
                && r.permissions.control
                && r.wants_virtual_display
        })
    }

    fn set_session_viewport(&self, session_id: &str, viewport: ClientViewport) {
        let mut guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(rec) = guard.get_mut(session_id) {
            rec.viewport = Some(viewport);
        }
    }

    fn has_active_session_on_virtual_display(&self) -> bool {
        if self.is_shutting_down() {
            return false;
        }
        let displays = self.cached_displays();
        let any_virtual_present = displays
            .iter()
            .any(|d| is_snug_display(d) || d.is_virtual == Some(true));
        let guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        guard.values().any(|r| {
            if !r.authenticated
                || !matches!(r.summary.mode, SessionMode::Control | SessionMode::View)
                || r.active_display_id.is_empty()
            {
                return false;
            }
            match displays.iter().find(|d| d.id == r.active_display_id) {
                Some(d) => is_snug_display(d) || d.is_virtual == Some(true),
                None => r.active_display_is_virtual && any_virtual_present,
            }
        })
    }

    pub fn sync_macos_dock_autohide(&self) {
        self.dock_autohide
            .reconcile_with(|| self.has_active_session_on_virtual_display());
        if self.dock_autohide.has_pending_restore() {
            if let Some(st) = self.self_weak.get().and_then(std::sync::Weak::upgrade) {
                schedule_macos_dock_restore_retry_if_needed(&st);
            }
        }
    }

    pub fn sync_windows_virtual_taskbar(&self) {
        let should_engage = self.has_active_session_on_virtual_display();
        self.virtual_display.reconcile_taskbars(should_engage);
    }

    pub fn sync_snug_observation(&self) {
        self.sync_macos_dock_autohide();
        self.sync_windows_virtual_taskbar();
        if self.snug_writer.path().is_none() {
            return;
        }
        let snug_available = if !self.is_shutting_down()
            && self.has_active_control_session_wanting_virtual_display()
        {
            self.fake_snug_companion || is_snug_installed()
        } else {
            false
        };
        // Serialize shutdown/session snapshot read + atomic file write so an older in-flight
        // caller can never overwrite a newer disconnect or shutdown clear.
        let _sync_guard = self
            .snug_sync_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if self.is_shutting_down() {
            let _ = self.snug_writer.write_cleared();
            return;
        }
        let (controllers, active_display_id, any_control_wants_virtual) = {
            let guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            let controllers: Vec<SnugControllerSnapshot> = guard
                .values()
                .filter(|r| r.authenticated)
                .map(|r| SnugControllerSnapshot {
                    session_id: r.summary.session_id.clone(),
                    client_id: r.summary.controller.id.clone(),
                    name: r.summary.controller.name.clone(),
                    platform: r.summary.controller.platform,
                    remote_addr: r.summary.remote_addr.clone(),
                    mode: r.summary.mode,
                    viewport: r.viewport.clone(),
                })
                .collect();
            let preferred_display = guard
                .values()
                .filter(|r| r.authenticated && !r.active_display_id.is_empty())
                .find(|r| r.summary.mode == SessionMode::Control)
                .or_else(|| {
                    guard
                        .values()
                        .find(|r| r.authenticated && !r.active_display_id.is_empty())
                })
                .map(|r| r.active_display_id.clone());
            let any_wants_vd = guard.values().any(|r| {
                r.authenticated
                    && r.summary.mode == SessionMode::Control
                    && r.permissions.control
                    && r.wants_virtual_display
            });
            (controllers, preferred_display, any_wants_vd)
        };
        let present = !controllers.is_empty();
        let snapshot = SnugObservationSnapshot::build(
            present,
            if present { active_display_id } else { None },
            controllers,
        );
        let allow_snug_assertion = present && any_control_wants_virtual && snug_available;
        let _ = self
            .snug_writer
            .write_snapshot_with_snug_hint(&snapshot, Some(allow_snug_assertion));
    }

    fn remove_session_record(&self, session_id: &str) -> RemovedSessionInfo {
        self.clear_deferred_virtual_display(session_id);
        let (removed, info, removed_rec) = {
            let mut guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            let prev = guard.remove(session_id);
            let info = RemovedSessionInfo {
                was_authenticated_control: prev.as_ref().is_some_and(|r| {
                    r.authenticated
                        && r.summary.mode == SessionMode::Control
                        && r.permissions.control
                }),
                was_authenticated_desktop: prev.as_ref().is_some_and(|r| {
                    r.authenticated
                        && matches!(r.summary.mode, SessionMode::Control | SessionMode::View)
                }),
                auth_kind: prev
                    .as_ref()
                    .map_or(SessionAuthKind::UnattendedCredential, |r| r.auth_kind),
                unattended_curtain_activated: prev
                    .as_ref()
                    .is_some_and(|r| r.unattended_curtain_activated),
                local_emergency_exit_triggered: prev
                    .as_ref()
                    .is_some_and(|r| r.local_emergency_exit_triggered),
                previous_active_display_id: prev.as_ref().and_then(|r| {
                    (!r.active_display_id.is_empty()).then(|| r.active_display_id.clone())
                }),
            };
            let snapshot = prev
                .is_some()
                .then(|| guard.values().map(|r| r.summary.clone()).collect());
            (snapshot, info, prev)
        };
        drop(removed_rec);
        if let Some(snapshot) = removed {
            self.emit_event(HostRuntimeEvent::SessionsChanged { sessions: snapshot });
        }
        info
    }

    pub fn broadcast_control(&self, msg: &DirectControlMsg, exclude_session: Option<&str>) {
        let require_clipboard = matches!(msg, DirectControlMsg::Clipboard { .. });
        if require_clipboard {
            let allow_unlock = self
                .config
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .allow_remote_unlock;
            if self.screen_lock.detect_status(allow_unlock).locked {
                return;
            }
        }
        let Ok(payload) = encode_json_vec(msg) else {
            return;
        };
        let senders: Vec<mpsc::UnboundedSender<CtrlOutboundItem>> = {
            let guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .iter()
                .filter(|(id, rec)| {
                    rec.authenticated
                        && (!require_clipboard || rec.permissions.clipboard)
                        && exclude_session.is_none_or(|ex| ex != id.as_str())
                })
                .map(|(_, rec)| rec.ctrl_tx.clone())
                .collect()
        };
        for tx in senders {
            let _ = tx.send(CtrlOutboundItem::Frame {
                channel: CHAN_CONTROL,
                payload: payload.clone(),
            });
        }
    }

    pub fn broadcast_clipboard_image(&self, png_bytes: &[u8], exclude_session: Option<&str>) {
        let allow_unlock = self
            .config
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .allow_remote_unlock;
        if self.screen_lock.detect_status(allow_unlock).locked {
            return;
        }
        let Some(encoded) = encode_clipboard_image_stream(None, png_bytes) else {
            return;
        };
        let senders: Vec<mpsc::UnboundedSender<CtrlOutboundItem>> = {
            let guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .iter()
                .filter(|(id, rec)| {
                    rec.authenticated
                        && rec.permissions.clipboard
                        && exclude_session.is_none_or(|ex| ex != id.as_str())
                })
                .map(|(_, rec)| rec.ctrl_tx.clone())
                .collect()
        };
        for tx in senders {
            send_encoded_clipboard_image(&tx, &encoded);
        }
    }

    pub fn disconnect_session(&self, session_id: &str) {
        self.auth.cancel_approval(session_id);
        let target = {
            let mut guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            guard.get_mut(session_id).map(|r| {
                r.explicit_disconnect = true;
                (r.ctrl_tx.clone(), r.kick_tx.clone())
            })
        };
        if let Some((sender, kick_tx)) = target {
            send_control_msg(
                &sender,
                &DirectControlMsg::Hangup {
                    reason: Some("host_disconnect".to_string()),
                },
            );
            let _ = sender.send(CtrlOutboundItem::Close);
            let _ = kick_tx.send(true);
        }
    }

    pub fn disconnect_all(&self) {
        let entries: Vec<(
            String,
            mpsc::UnboundedSender<CtrlOutboundItem>,
            watch::Sender<bool>,
        )> = {
            let mut guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .iter_mut()
                .map(|(id, rec)| {
                    rec.explicit_disconnect = true;
                    (id.clone(), rec.ctrl_tx.clone(), rec.kick_tx.clone())
                })
                .collect()
        };
        for (id, tx, kick_tx) in entries {
            self.auth.cancel_approval(&id);
            send_control_msg(
                &tx,
                &DirectControlMsg::Hangup {
                    reason: Some("host_disconnect".to_string()),
                },
            );
            let _ = tx.send(CtrlOutboundItem::Close);
            let _ = kick_tx.send(true);
        }
    }

    fn supersede_session(&self, session_id: &str) {
        self.auth.cancel_approval(session_id);
        let target = {
            let guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            guard.get(session_id).map(|r| r.kick_tx.clone())
        };
        if let Some(kick_tx) = target {
            let _ = kick_tx.send(true);
        }
    }

    fn preempt_other_control_sessions(
        &self,
        keep_session_id: &str,
        exclude_superseded: Option<&str>,
    ) -> usize {
        let targets: Vec<(
            String,
            mpsc::UnboundedSender<CtrlOutboundItem>,
            watch::Sender<bool>,
        )> = {
            let mut guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            if guard
                .get(keep_session_id)
                .is_some_and(|r| r.explicit_disconnect)
            {
                return 0;
            }
            guard
                .iter_mut()
                .filter(|(sid, rec)| {
                    sid.as_str() != keep_session_id
                        && exclude_superseded != Some(sid.as_str())
                        && rec.authenticated
                        && rec.summary.mode == SessionMode::Control
                        && rec.permissions.control
                })
                .map(|(sid, rec)| {
                    rec.explicit_disconnect = true;
                    (sid.clone(), rec.ctrl_tx.clone(), rec.kick_tx.clone())
                })
                .collect()
        };
        let count = targets.len();
        for (sid, ctrl_tx, kick_tx) in targets {
            self.input_dispatcher.release_session(&sid);
            self.auth.cancel_approval(&sid);
            send_control_msg(
                &ctrl_tx,
                &DirectControlMsg::Hangup {
                    reason: Some("session_preempted".to_string()),
                },
            );
            let _ = ctrl_tx.send(CtrlOutboundItem::Close);
            let _ = kick_tx.send(true);
        }
        count
    }

    fn rotate_temp_password(&self) {
        self.pending_temp_pw_rotate_on_control_idle
            .store(false, Ordering::Release);
        let passwords = self.auth.refresh_temp_password();
        self.emit_event(HostRuntimeEvent::PasswordsChanged { passwords });
    }

    fn is_explicitly_disconnected(&self, session_id: &str) -> bool {
        let guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        guard.get(session_id).is_some_and(|r| r.explicit_disconnect)
    }

    pub fn update_config(&self, patch: HostConfigPatch) {
        let mut disconnect_existing = false;
        let mut clipboard_re_enabled = false;
        let mut patched_quality: Option<QualitySettings> = None;
        let mut patched_share_audio: Option<bool> = None;
        {
            let mut guard = self.config.write().unwrap_or_else(|e| e.into_inner());
            if let Some(name) = patch.device_name {
                let trimmed = name.trim();
                if !trimmed.is_empty() {
                    guard.device_name = trimmed.to_string();
                }
            }
            if let Some(allow) = patch.allow_incoming {
                guard.allow_incoming = allow;
                if !allow {
                    disconnect_existing = true;
                }
            }
            if let Some(lan) = patch.lan_discovery {
                guard.lan_discovery = lan;
            }
            if let Some(pw) = patch.accept_password {
                guard.accept_password = pw;
            }
            if let Some(ap) = patch.accept_approve {
                guard.accept_approve = ap;
            }
            if let Some(perms) = patch.default_permissions {
                guard.default_permissions = perms;
            }
            if let Some(quality) = patch.quality {
                guard.quality = quality.clone();
                patched_quality = Some(quality);
            }
            if let Some(share_audio) = patch.share_audio {
                if guard.share_audio != share_audio {
                    patched_share_audio = Some(share_audio);
                }
                guard.share_audio = share_audio;
            }
            if let Some(clip_sync) = patch.clipboard_sync {
                if !guard.clipboard_sync && clip_sync {
                    clipboard_re_enabled = true;
                }
                guard.clipboard_sync = clip_sync;
            }
            if let Some(policy) = patch.temp_password_policy {
                guard.temp_password_policy = policy;
            }
            if let Some(auto) = patch.auto_accept {
                guard.auto_accept = auto;
            }
            if let Some(policy) = patch.auto_lock_on_disconnect {
                guard.auto_lock_on_disconnect = policy;
            }
            if let Some(allow_unlock) = patch.allow_remote_unlock {
                guard.allow_remote_unlock = allow_unlock;
            }
            if let Some(raw_relay_url) = patch.relay_url {
                let trimmed = raw_relay_url.trim();
                guard.relay_url = if trimmed.is_empty() {
                    None
                } else {
                    iwr_protocol::normalize_relay_base_url(trimmed)
                };
            }
            if let Some(raw_relay_token) = patch.relay_token {
                let trimmed = raw_relay_token.trim();
                guard.relay_token = (!trimmed.is_empty()).then(|| trimmed.to_string());
            }
            let next_relay = RelayConnectorTarget::from_fields(
                guard.relay_url.as_deref(),
                guard.relay_token.as_deref(),
                guard.allow_incoming,
            );
            self.relay_target_tx.send_if_modified(|cur| {
                if *cur != next_relay {
                    *cur = next_relay;
                    true
                } else {
                    false
                }
            });
        }
        if let Some(quality) = patched_quality {
            let _ = self.quality_tx.send(quality);
        }
        if let Some(share_audio) = patched_share_audio {
            self.audio_hub.set_share_enabled(share_audio);
            let _ = self.share_audio_tx.send(share_audio);
        }
        if clipboard_re_enabled && self.has_clipboard_session() {
            self.clipboard.sync_baseline();
        }
        if let Some(policy) = patch.privacy_curtain_policy {
            let _ = self.set_privacy_curtain_policy(policy);
        }
        if disconnect_existing {
            self.disconnect_all();
        }
    }

    pub fn trigger_local_privacy_exit(&self) {
        {
            let mut guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            for rec in guard.values_mut() {
                if rec.authenticated
                    && rec.summary.mode == SessionMode::Control
                    && rec.permissions.control
                {
                    rec.local_emergency_exit_triggered = true;
                }
            }
        }
        let curtain = self.privacy_curtain.get();
        let was_active = curtain.local_emergency_exit();
        if was_active {
            self.diag_log
                .log_event("privacy_curtain_exit", "reason=local_emergency_exit");
        }
        self.emit_event(HostRuntimeEvent::PrivacyCurtainChanged { enabled: false });
        self.emit_event(HostRuntimeEvent::VirtualDisplayChanged {
            status: self.virtual_display_status(),
        });
        self.broadcast_control(&DirectControlMsg::PrivacyState { enabled: false }, None);
    }

    pub fn set_privacy_curtain_policy(
        &self,
        policy: PrivacyCurtainPolicy,
    ) -> PrivacyCurtainPolicy {
        let curtain = self.privacy_curtain.get();
        let outcome = curtain.set_policy(policy);
        self.diag_log.log_event(
            "privacy_curtain_req",
            &format!(
                "source=host policy={policy:?} effective_policy={:?} active={} active_changed={}",
                outcome.policy, outcome.active, outcome.active_changed
            ),
        );
        if outcome.active_changed && !outcome.active {
            self.diag_log
                .log_event("privacy_curtain_exit", "reason=policy_change");
        }
        if outcome.active_changed {
            self.emit_event(HostRuntimeEvent::PrivacyCurtainChanged {
                enabled: outcome.active,
            });
            self.broadcast_control(
                &DirectControlMsg::PrivacyState {
                    enabled: outcome.active,
                },
                None,
            );
        }
        if outcome.policy_changed || outcome.active_changed {
            self.emit_event(HostRuntimeEvent::VirtualDisplayChanged {
                status: self.virtual_display_status(),
            });
        }
        outcome.policy
    }

    pub fn set_manual_privacy_curtain(&self, enabled: bool) -> bool {
        let target = if enabled {
            PrivacyCurtainPolicy::Always
        } else {
            PrivacyCurtainPolicy::Off
        };
        self.set_privacy_curtain_policy(target) != PrivacyCurtainPolicy::Off
    }

    pub fn create_manual_virtual_display(
        &self,
        preset: VirtualDisplayPreset,
        width: Option<u32>,
        height: Option<u32>,
        scale: Option<f64>,
    ) -> Option<DisplayInfo> {
        let created = self
            .virtual_display
            .create_manual(preset, width, height, scale)?;
        self.refresh_displays_blocking();
        self.emit_event(HostRuntimeEvent::VirtualDisplayChanged {
            status: self.virtual_display_status(),
        });
        Some(created)
    }

    pub fn remove_manual_virtual_display(&self, id: &str) -> bool {
        let removed = self.virtual_display.remove_manual(id);
        if removed {
            self.refresh_displays_blocking();
            self.emit_event(HostRuntimeEvent::VirtualDisplayChanged {
                status: self.virtual_display_status(),
            });
        }
        removed
    }

    pub fn recorded_input_ops(&self) -> Vec<RecordedInputOp> {
        self.fake_input
            .as_ref()
            .map(|f| f.ops())
            .unwrap_or_default()
    }

    pub fn local_addrs(&self) -> Vec<String> {
        enumerate_host_addrs(self.bound_port)
    }

    pub fn shutdown(&self) {
        if self.shutdown_once.swap(true, Ordering::AcqRel) {
            return;
        }
        let _ = self.shutdown_tx.send(true);
        self.resume_store.cancel_all_rotations();
        self.audio_hub.shutdown();
        self.input_dispatcher.shutdown();
        self.disconnect_all();
        self.input_dispatcher.release_all();
        if !self.fake_capture {
            let all_displays = self.refresh_displays_blocking();
            self.window_restore
                .evacuate_and_restore_before_teardown(&all_displays, None);
        }
        self.virtual_display.shutdown_all();
        self.virtual_display.reconcile_idle();
        self.virtual_display.reconcile_taskbars(false);
        if cfg!(target_os = "macos") && !self.fake_capture {
            let _ = request_snug_graceful_teardown();
        }
        self.privacy_curtain.get().shutdown();
        self.screen_lock.set_session_keep_awake(false);
        self.deferred_virtual_displays
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        {
            let _guard = self
                .keep_awake_sync_lock
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            self.sync_win32_uipi_fallback_token_locked(false);
        }
        #[cfg(windows)]
        if !self.fake_capture && self.fake_input.is_none() {
            iwr_input::win32::set_input_diag_callback(None);
        }
        self.sync_snug_observation();
        if !self.fake_capture {
            let physical_displays = self.refresh_displays_blocking();
            self.window_restore.restore_and_clear(&physical_displays);
        }
    }
}

pub(crate) fn start_host_server(
    config: HostServerConfig,
) -> Result<Arc<SharedHostState>, io::Error> {
    let initial_privacy_policy = config.effective_privacy_curtain_policy();
    let std_listener = StdTcpListener::bind(config.bind_addr)?;
    std_listener.set_nonblocking(true)?;
    let bound_port = std_listener.local_addr()?.port();

    let fingerprint = config.identity.fingerprint();
    let capture = create_capture_backend(config.fake_capture);
    let mut initial_displays = capture.list_displays();

    let snug_writer = if config.fake_capture
        && config.snug_state_path.is_none()
        && std::env::var_os("IWR_SNUG_STATE_PATH")
            .filter(|v| !v.is_empty())
            .is_none()
    {
        SnugObservationWriter::disabled()
    } else {
        SnugObservationWriter::new(config.snug_state_path)
    };
    let is_fake_wr = config.fake_capture || config.fake_windows;
    let window_restore = Arc::new(WindowRestoreManager::new_with_snug_path(
        is_fake_wr,
        snug_writer.path(),
    ));
    let recovered_crash_windows = if !is_fake_wr {
        window_restore.recover_from_crash_marker(&initial_displays)
    } else {
        false
    };

    let use_fake_input = config.fake_capture
        || config.fake_vdd
        || config.fake_windows
        || config.fake_input_log.is_some();
    let (input_backend, fake_input): (Arc<dyn InputBackend>, Option<Arc<FakeInputBackend>>) =
        if use_fake_input {
            let fake = Arc::new(FakeInputBackend::with_log_path(
                config.fake_input_log.clone(),
            ));
            (fake.clone(), Some(fake))
        } else {
            (create_input_backend(false, None), None)
        };
    let input_dispatcher = Arc::new(TrackedInputDispatcher::new(input_backend));

    let virtual_display = Arc::new(VirtualDisplayManager::new_with_capture_mode_and_snug_path(
        capture.clone(),
        config.fake_vdd,
        config.fake_capture,
        snug_writer.path(),
    ));
    if recovered_crash_windows && !config.fake_capture {
        initial_displays = capture.refresh_displays();
    }
    let screen_lock = Arc::new(ScreenLockController::new(config.fake_capture));
    let auth_dialog = Arc::new(AuthDialogManager::new(config.fake_capture));
    let workbench = Arc::new(WorkbenchManager::new_with_capture_mode(
        config.fake_windows,
        config.fake_capture,
    ));
    let files = Arc::new(FileTransferManager::new(
        config.download_dir.clone(),
        config.sandbox_files,
    ));
    let clipboard = Arc::new(ClipboardManager::new(
        config.fake_capture || config.fake_vdd || config.fake_windows,
    ));
    let simulated_dock = config.fake_capture || config.fake_vdd || config.fake_snug_companion;
    let dock_autohide = MacosDockAutoHideGuard::new(simulated_dock, snug_writer.path());
    let fake_snug_companion = config.fake_snug_companion;
    let initial_relay_url = config
        .relay_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(iwr_protocol::normalize_relay_base_url);
    let initial_relay_token = config
        .relay_token
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let (relay_target_tx, _) = watch::channel(RelayConnectorTarget::from_fields(
        initial_relay_url.as_deref(),
        initial_relay_token.as_deref(),
        config.allow_incoming,
    ));
    let (events_tx, _) = broadcast::channel(128);
    let (quality_tx, _) = watch::channel(config.quality.clone());
    let (share_audio_tx, _) = watch::channel(config.share_audio);
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let audio_hub = Arc::new(AudioHub::new(config.fake_capture, config.share_audio));
    let diag_log = Arc::new(DiagnosticLogger::new(config.diag_log_path));

    let shared = Arc::new(SharedHostState {
        bound_port,
        identity: config.identity,
        fingerprint,
        config: RwLock::new(MutableHostConfig {
            device_name: config.device_name,
            allow_incoming: config.allow_incoming,
            lan_discovery: config.lan_discovery,
            accept_password: config.accept_password,
            accept_approve: config.accept_approve,
            default_permissions: config.default_permissions,
            quality: config.quality,
            share_audio: config.share_audio,
            clipboard_sync: config.clipboard_sync,
            temp_password_policy: config.temp_password_policy,
            auto_accept: config.auto_accept,
            auto_lock_on_disconnect: config.auto_lock_on_disconnect,
            allow_remote_unlock: config.allow_remote_unlock,
            relay_url: initial_relay_url,
            relay_token: initial_relay_token,
        }),
        relay_target_tx,
        quality_tx,
        share_audio_tx,
        audio_hub,
        auth: Arc::new(AuthManager::new()),
        pre_auth_pbkdf2_sem: Arc::new(Semaphore::new(MAX_CONCURRENT_PRE_AUTH_PBKDF2)),
        resume_store: Arc::new(ResumeStore::new(config.resume_window)),
        drop_auto_lock_grace: config.drop_auto_lock_grace,
        capture,
        cached_displays: RwLock::new(initial_displays),
        input_dispatcher,
        remote_input: Arc::new(RemoteInputTracker::new()),
        fake_input,
        virtual_display,
        privacy_curtain: OnceCellCurtain::new(),
        screen_lock,
        auth_dialog,
        keep_awake_sync_lock: Mutex::new(()),
        was_locked_on_connect: AtomicBool::new(false),
        pending_temp_pw_rotate_on_control_idle: AtomicBool::new(false),
        deferred_virtual_displays: Mutex::new(HashMap::new()),
        #[cfg(test)]
        defer_windows_vd_on_lock_override: AtomicBool::new(false),
        uipi_notice_sent: AtomicBool::new(false),
        #[cfg(windows)]
        uipi_fallback_token: Mutex::new(None),
        #[cfg(windows)]
        uipi_token_last_registered: Mutex::new(None),
        workbench,
        window_restore,
        files,
        clipboard,
        diag_log,
        snug_writer,
        dock_autohide,
        dock_restore_retry_running: AtomicBool::new(false),
        self_weak: std::sync::OnceLock::new(),
        snug_sync_lock: Mutex::new(()),
        fake_vdd: config.fake_vdd,
        fake_capture: config.fake_capture,
        fake_snug_companion,
        simulated_text_focus: RwLock::new(None),
        outbound_targets: RwLock::new(HashSet::new()),
        sessions: Mutex::new(BTreeMap::new()),
        events_tx,
        shutdown_once: AtomicBool::new(false),
        shutdown_tx,
        shutdown_rx,
    });

    let _ = shared.self_weak.set(Arc::downgrade(&shared));
    #[cfg(windows)]
    if !use_fake_input {
        let weak_for_input_diag = Arc::downgrade(&shared);
        iwr_input::win32::set_input_diag_callback(Some(Arc::new(move |ev| {
            let Some(st) = weak_for_input_diag.upgrade() else {
                return;
            };
            match ev {
                iwr_input::Win32InputDiagEvent::UipiDenied {
                    win32_error,
                    fallback_attempted,
                    fallback_ok,
                } => {
                    st.diag_log.log_event_rate_limited(
                        "win32_uipi_denied",
                        Duration::from_secs(10),
                        "win32_input_uipi_denied",
                        &format!(
                            "win32_error={win32_error} fallback_attempted={fallback_attempted} fallback_ok={fallback_ok}"
                        ),
                    );
                    if fallback_attempted && fallback_ok {
                        st.diag_log.log_event_rate_limited(
                            "win32_worker_fallback",
                            Duration::from_secs(30),
                            "win32_input_worker_fallback",
                            &format!("uipi=true win32_error={win32_error} ok=true"),
                        );
                    }
                    if !fallback_ok && !st.uipi_notice_sent.swap(true, Ordering::AcqRel) {
                        st.broadcast_control(
                            &DirectControlMsg::Notice {
                                level: NoticeLevel::Warn,
                                code: "win32_input_uipi_blocked".to_string(),
                                text: "当前被控窗口为管理员权限窗口，系统已拦截远程键鼠输入。请启用 iwRemoteService 锁屏穿透服务或以管理员身份运行被控端。".to_string(),
                            },
                            None,
                        );
                    }
                }
                iwr_input::Win32InputDiagEvent::SendInputError { win32_error } => {
                    st.diag_log.log_event_rate_limited(
                        "win32_send_input_failed",
                        Duration::from_secs(10),
                        "win32_send_input_error",
                        &format!("win32_error={win32_error}"),
                    );
                }
                iwr_input::Win32InputDiagEvent::WorkerFallbackUsed { uipi, ok } => {
                    st.diag_log.log_event_rate_limited(
                        "win32_worker_fallback_used",
                        Duration::from_secs(30),
                        "win32_input_worker_fallback",
                        &format!("uipi={uipi} ok={ok}"),
                    );
                }
            }
        })));
    }
    if shared.dock_autohide.has_pending_restore() {
        schedule_macos_dock_restore_retry_if_needed(&shared);
    }
    let weak_for_curtain = Arc::downgrade(&shared);
    let simulated_curtain = config.fake_capture || config.fake_vdd || config.fake_windows;
    let curtain_mgr = Arc::new(PrivacyCurtainManager::new_with_privacy_policy(
        simulated_curtain,
        initial_privacy_policy,
        Arc::new(move || {
            if let Some(st) = weak_for_curtain.upgrade() {
                st.trigger_local_privacy_exit();
            }
        }),
    ));
    curtain_mgr.set_remote_input_tracker(shared.remote_input.clone());
    curtain_mgr.set_diag_log(shared.diag_log.clone());
    shared.privacy_curtain.set(curtain_mgr);

    let loop_state = shared.clone();
    if let Ok(rt_handle) = tokio::runtime::Handle::try_current() {
        let _guard = rt_handle.enter();
        let listener = TokioTcpListener::from_std(std_listener)?;
        rt_handle.spawn(run_accept_loop(listener, loop_state));
    } else {
        std::thread::Builder::new()
            .name("iwr-host-runtime".to_string())
            .spawn(move || {
                let Ok(rt) = tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .enable_all()
                    .build()
                else {
                    return;
                };
                rt.block_on(async move {
                    let Ok(listener) = TokioTcpListener::from_std(std_listener) else {
                        return;
                    };
                    run_accept_loop(listener, loop_state).await;
                });
            })?;
    }

    Ok(shared)
}

async fn run_accept_loop(listener: TokioTcpListener, state: Arc<SharedHostState>) {
    let clipboard_task = tokio::spawn(run_clipboard_poll_loop(state.clone()));
    let relay_task = tokio::spawn(run_host_relay_connector(
        state.clone(),
        state.relay_target_tx.subscribe(),
    ));
    let conn_semaphore = Arc::new(Semaphore::new(MAX_CONCURRENT_TCP_CONNECTIONS));
    let mut shutdown_rx = state.subscribe_shutdown();
    loop {
        if state.is_shutting_down() {
            break;
        }
        tokio::select! {
            _ = wait_watch_true(&mut shutdown_rx) => break,
            accepted = listener.accept() => {
                let Ok((stream, peer_addr)) = accepted else {
                    continue;
                };
                if state.is_shutting_down() {
                    break;
                }
                let Ok(conn_permit) = conn_semaphore.clone().try_acquire_owned() else {
                    eprintln!(
                        "[iwr-host] dropping TCP connection from {peer_addr}: concurrent limit ({MAX_CONCURRENT_TCP_CONNECTIONS}) exhausted"
                    );
                    drop(stream);
                    continue;
                };
                configure_accepted_tcp_socket(&stream);
                let conn_state = state.clone();
                tokio::spawn(async move {
                    let _conn_permit = conn_permit;
                    handle_tcp_connection(stream, peer_addr, conn_state).await;
                });
            }
        }
    }
    clipboard_task.abort();
    relay_task.abort();
}

async fn run_clipboard_poll_loop(state: Arc<SharedHostState>) {
    let mut interval = tokio::time::interval(Duration::from_millis(200));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut shutdown_rx = state.subscribe_shutdown();
    loop {
        if state.is_shutting_down() {
            break;
        }
        tokio::select! {
            _ = wait_watch_true(&mut shutdown_rx) => break,
            _ = interval.tick() => {
                if !state.is_clipboard_sync_enabled() || !state.has_clipboard_session() {
                    continue;
                }
                let st_clip = state.clone();
                let Ok((maybe_text, maybe_image)) = tokio::task::spawn_blocking(move || {
                    let allow_unlock = st_clip
                        .config
                        .read()
                        .unwrap_or_else(|e| e.into_inner())
                        .allow_remote_unlock;
                    if st_clip.screen_lock.detect_status(allow_unlock).locked {
                        return (None, None);
                    }
                    (
                        st_clip.clipboard.poll_host_change(),
                        st_clip.clipboard.poll_host_image_change(),
                    )
                })
                .await
                else {
                    continue;
                };
                if !state.is_clipboard_sync_enabled() {
                    continue;
                }
                if let Some(text) = maybe_text {
                    state.broadcast_control(&DirectControlMsg::Clipboard { text }, None);
                }
                if let Some(png) = maybe_image {
                    state.broadcast_clipboard_image(&png, None);
                }
            }
        }
    }
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n").map(|p| p + 4)
}

async fn write_http_response(
    stream: &mut TcpStream,
    status_line: &str,
    content_type: &str,
    body: &[u8],
    include_body: bool,
) {
    let header = format!(
        "HTTP/1.1 {status_line}\r\n\
         Content-Type: {content_type}\r\n\
         Access-Control-Allow-Origin: *\r\n\
         Access-Control-Allow-Methods: GET, HEAD, OPTIONS\r\n\
         Cache-Control: no-store\r\n\
         Content-Length: {}\r\n\
         Connection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(header.as_bytes()).await;
    if include_body && !body.is_empty() {
        let _ = stream.write_all(body).await;
    }
    let _ = stream.flush().await;
    let _ = stream.shutdown().await;
}

fn configure_accepted_tcp_socket(stream: &TcpStream) {
    let _ = stream.set_nodelay(true);
    let sock_ref = socket2::SockRef::from(stream);
    let keepalive = socket2::TcpKeepalive::new().with_time(Duration::from_secs(15));
    #[cfg(any(
        target_os = "android",
        target_os = "dragonfly",
        target_os = "freebsd",
        target_os = "fuchsia",
        target_os = "illumos",
        target_os = "ios",
        target_os = "visionos",
        target_os = "linux",
        target_os = "macos",
        target_os = "netbsd",
        target_os = "tvos",
        target_os = "watchos",
        target_os = "windows",
        target_os = "cygwin",
        target_os = "nuttx",
    ))]
    let keepalive = keepalive.with_interval(Duration::from_secs(5));
    let _ = sock_ref.set_tcp_keepalive(&keepalive);
}

struct PreAuthCappedStream {
    inner: TcpStream,
    authenticated: Arc<AtomicBool>,
    budget_remaining: Arc<AtomicUsize>,
}

impl PreAuthCappedStream {
    fn new(inner: TcpStream) -> (Self, Arc<AtomicBool>, Arc<AtomicUsize>) {
        let authenticated = Arc::new(AtomicBool::new(false));
        let budget_remaining = Arc::new(AtomicUsize::new(PRE_AUTH_MAX_FRAME_BYTES + 1024));
        let stream = Self {
            inner,
            authenticated: Arc::clone(&authenticated),
            budget_remaining: Arc::clone(&budget_remaining),
        };
        (stream, authenticated, budget_remaining)
    }
}

impl tokio::io::AsyncRead for PreAuthCappedStream {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<io::Result<()>> {
        if self.authenticated.load(Ordering::Acquire) {
            return std::pin::Pin::new(&mut self.inner).poll_read(cx, buf);
        }
        let budget = self.budget_remaining.load(Ordering::Acquire);
        if budget == 0 {
            return std::task::Poll::Ready(Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "pre-auth frame exceeds 64 KiB cap",
            )));
        }
        let before = buf.filled().len();
        let poll = std::pin::Pin::new(&mut self.inner).poll_read(cx, buf);
        let read_bytes = buf.filled().len().saturating_sub(before);
        if read_bytes > 0 {
            let next = budget.saturating_sub(read_bytes);
            self.budget_remaining.store(next, Ordering::Release);
            if read_bytes > budget {
                return std::task::Poll::Ready(Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "pre-auth frame exceeds 64 KiB cap",
                )));
            }
        }
        poll
    }
}

impl tokio::io::AsyncWrite for PreAuthCappedStream {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<io::Result<usize>> {
        std::pin::Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_flush(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

async fn peek_and_upgrade(
    mut stream: TcpStream,
    state: &SharedHostState,
) -> Option<(
    WebSocketStream<PreAuthCappedStream>,
    Arc<AtomicBool>,
    Arc<AtomicUsize>,
)> {
    configure_accepted_tcp_socket(&stream);
    let mut peek_buf = [0u8; 4096];
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);

    let hdr_end = loop {
        let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
        if rem.is_zero() {
            return None;
        }
        let Ok(Ok(n)) = tokio::time::timeout(rem, stream.peek(&mut peek_buf)).await else {
            return None;
        };
        if n == 0 {
            return None;
        }
        if let Some(end) = find_header_end(&peek_buf[..n]) {
            break end;
        }
        if n >= peek_buf.len() {
            return None;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    };

    let header_str = std::str::from_utf8(&peek_buf[..hdr_end]).ok()?;
    let mut lines = header_str.split("\r\n");
    let req_line = lines.next()?;
    let mut parts = req_line.split_whitespace();
    let method = parts.next()?;
    let raw_target = parts.next()?;
    let path = raw_target.split('?').next().unwrap_or(raw_target);

    let mut is_ws_upgrade = false;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            if k.trim().eq_ignore_ascii_case("upgrade")
                && v.trim().eq_ignore_ascii_case("websocket")
            {
                is_ws_upgrade = true;
            }
        }
    }

    if path == "/iwr-direct" && is_ws_upgrade && method.eq_ignore_ascii_case("GET") {
        let ws_cfg = WebSocketConfig {
            max_message_size: Some(32 * 1024 * 1024),
            max_frame_size: Some(16 * 1024 * 1024),
            ..Default::default()
        };

        let cb = |req: &Request, resp: Response| -> Result<Response, ErrorResponse> {
            if req.uri().path() != "/iwr-direct" {
                let mut err = Response::builder()
                    .status(StatusCode::NOT_FOUND)
                    .body(Some("Not Found".to_string()))
                    .unwrap_or_else(|_| ErrorResponse::new(Some("Not Found".to_string())));
                *err.status_mut() = StatusCode::NOT_FOUND;
                return Err(err);
            }
            Ok(resp)
        };

        let (capped_stream, pre_auth_ok, pre_auth_budget) = PreAuthCappedStream::new(stream);
        let ws = accept_hdr_async_with_config(capped_stream, cb, Some(ws_cfg))
            .await
            .ok()?;
        return Some((ws, pre_auth_ok, pre_auth_budget));
    }

    // Plain HTTP request: consume peeked headers cleanly before replying.
    let mut discard = vec![0u8; hdr_end];
    if stream.read_exact(&mut discard).await.is_err() {
        return None;
    }

    if path == "/healthz" {
        if method.eq_ignore_ascii_case("OPTIONS") {
            write_http_response(&mut stream, "204 No Content", "text/plain", b"", false).await;
        } else if method.eq_ignore_ascii_case("HEAD") {
            write_http_response(
                &mut stream,
                "200 OK",
                "application/json",
                HEALTHZ_JSON.as_bytes(),
                false,
            )
            .await;
        } else if method.eq_ignore_ascii_case("GET") {
            write_http_response(
                &mut stream,
                "200 OK",
                "application/json",
                HEALTHZ_JSON.as_bytes(),
                true,
            )
            .await;
        } else {
            write_http_response(
                &mut stream,
                "405 Method Not Allowed",
                "text/plain",
                b"Method Not Allowed",
                true,
            )
            .await;
        }
    } else if path == "/iwr-beacon" {
        if method.eq_ignore_ascii_case("OPTIONS") {
            let header = "HTTP/1.1 204 No Content\r\n\
                 Access-Control-Allow-Origin: *\r\n\
                 Access-Control-Allow-Methods: GET, HEAD, OPTIONS\r\n\
                 Access-Control-Max-Age: 600\r\n\
                 Content-Length: 0\r\n\
                 Connection: close\r\n\r\n";
            let _ = stream.write_all(header.as_bytes()).await;
            let _ = stream.flush().await;
            let _ = stream.shutdown().await;
        } else if method.eq_ignore_ascii_case("GET") || method.eq_ignore_ascii_case("HEAD") {
            let (allow_incoming, lan_discovery, device_name) = {
                let cfg = state.config.read().unwrap_or_else(|e| e.into_inner());
                (
                    cfg.allow_incoming,
                    cfg.lan_discovery,
                    cfg.device_name.clone(),
                )
            };
            let fake_capture = state.fake_capture;
            if !allow_incoming || !lan_discovery {
                write_http_response(
                    &mut stream,
                    "404 Not Found",
                    "application/json",
                    NOT_FOUND_JSON.as_bytes(),
                    method.eq_ignore_ascii_case("GET"),
                )
                .await;
            } else {
                let identity = BeaconIdentity::new(
                    state.fingerprint.clone(),
                    device_name,
                    Platform::current(),
                    state.bound_port,
                    Vec::new(),
                );
                let beacon = tokio::task::spawn_blocking(move || {
                    let identity = if fake_capture {
                        identity
                    } else {
                        identity.with_mac(iwr_lan::cached_primary_mac_addr())
                    };
                    LanBeacon::from_identity(&identity)
                })
                .await
                .ok();
                if let Some(body) = beacon.and_then(|b| serde_json::to_vec(&b).ok()) {
                    write_http_response(
                        &mut stream,
                        "200 OK",
                        "application/json",
                        &body,
                        method.eq_ignore_ascii_case("GET"),
                    )
                    .await;
                } else {
                    write_http_response(
                        &mut stream,
                        "500 Internal Server Error",
                        "application/json",
                        NOT_FOUND_JSON.as_bytes(),
                        method.eq_ignore_ascii_case("GET"),
                    )
                    .await;
                }
            }
        } else {
            write_http_response(
                &mut stream,
                "405 Method Not Allowed",
                "text/plain",
                b"Method Not Allowed",
                true,
            )
            .await;
        }
    } else if path == "/iwr-direct" {
        write_http_response(
            &mut stream,
            "426 Upgrade Required",
            "text/plain",
            b"Upgrade Required",
            true,
        )
        .await;
    } else {
        write_http_response(
            &mut stream,
            "404 Not Found",
            "application/json",
            NOT_FOUND_JSON.as_bytes(),
            true,
        )
        .await;
    }
    None
}

struct RemovedSessionInfo {
    was_authenticated_control: bool,
    was_authenticated_desktop: bool,
    auth_kind: SessionAuthKind,
    unattended_curtain_activated: bool,
    local_emergency_exit_triggered: bool,
    previous_active_display_id: Option<String>,
}

#[derive(Debug, Clone, Copy)]
struct TextFocusPointerState {
    pointer_norm: (f64, f64),
    last_left_down_at_ms: Option<u64>,
    last_left_down_norm: Option<(f64, f64)>,
}

impl Default for TextFocusPointerState {
    fn default() -> Self {
        Self {
            pointer_norm: (0.5, 0.5),
            last_left_down_at_ms: None,
            last_left_down_norm: None,
        }
    }
}

struct SessionVideoState {
    session_id: String,
    peer_ip: String,
    client_platform: Platform,
    session_mode: SessionMode,
    permissions: Permissions,
    active_display_id: RwLock<String>,
    active_is_virtual: AtomicBool,
    last_announced_displays: Mutex<Vec<DisplayInfo>>,
    user_selected_display: AtomicBool,
    wants_virtual_display: AtomicBool,
    snug_switched: AtomicBool,
    last_snug_companion: AtomicBool,
    session_started_at: Instant,
    controller_viewport: Mutex<Option<ClientViewport>>,
    user_overrode_quality: AtomicBool,
    can_control: bool,
    can_terminal: bool,
    quality: RwLock<QualitySettings>,
    tiled_codec: AtomicBool,
    h264_codec: AtomicBool,
    max_inflight: AtomicU32,
    lossless_settle: AtomicBool,
    cursor_shape_enabled: AtomicBool,
    text_focus_enabled: AtomicBool,
    text_focus_gen: AtomicU64,
    text_focus_pointer: Mutex<TextFocusPointerState>,
    user_wants_audio: AtomicBool,
    audio_enabled: AtomicBool,
    sent_frame_seq: AtomicU32,
    acked_frame_seq: AtomicU32,
    inflight_motion: AtomicU32,
    last_frame_pixels: AtomicU64,
    output_scale_permille: AtomicU16,
    force_refresh: AtomicBool,
    display_reconcile_epoch: AtomicU64,
    display_commit_lock: Arc<Mutex<()>>,
    screen_locked: AtomicBool,
    last_capture_err_ms: AtomicU64,
    last_input_wake_ms: AtomicU64,
    capture_shot_inflight: Arc<AtomicUsize>,
    wake_notify: Notify,
    auth_dialog_wake: Notify,
    abr: Mutex<AbrController>,
}

fn select_primary_display_id(displays: &[DisplayInfo]) -> String {
    displays
        .iter()
        .find(|d| d.primary)
        .or_else(|| displays.first())
        .map(|d| d.id.clone())
        .unwrap_or_else(|| "primary".to_string())
}

fn is_virtual_or_snug_display(d: &DisplayInfo) -> bool {
    d.is_virtual == Some(true) || is_snug_display(d)
}

fn select_primary_physical_display_id(displays: &[DisplayInfo]) -> String {
    displays
        .iter()
        .find(|d| d.primary && !is_virtual_or_snug_display(d))
        .or_else(|| displays.iter().find(|d| !is_virtual_or_snug_display(d)))
        .map(|d| d.id.clone())
        .unwrap_or_else(|| select_primary_display_id(displays))
}

fn should_defer_display_while_locked(d: &DisplayInfo, defer_virtual_on_lock: bool) -> bool {
    is_snug_display(d) || (defer_virtual_on_lock && d.is_virtual == Some(true) && !d.primary)
}

fn resolve_initial_wants_virtual_display(
    mode: SessionMode,
    client_platform: Platform,
    prefer_virtual_display: Option<bool>,
) -> bool {
    if mode != SessionMode::Control {
        return false;
    }
    match prefer_virtual_display {
        Some(pref) => pref,
        None => matches!(client_platform, Platform::Ios | Platform::Android),
    }
}

struct InitialDisplaySelectInput<'a> {
    is_control: bool,
    is_locked: bool,
    defer_virtual_on_lock: bool,
    wants_virtual_display: bool,
    transferred_vd_id: Option<&'a str>,
    displays: &'a [DisplayInfo],
    vp_phys: (u32, u32, f64),
}

fn select_initial_display_id(input: &InitialDisplaySelectInput<'_>) -> String {
    if !input.is_control {
        return select_primary_physical_display_id(input.displays);
    }
    if input.is_locked {
        return input
            .transferred_vd_id
            .filter(|vd_id| {
                input.displays.iter().any(|d| {
                    d.id == *vd_id
                        && !should_defer_display_while_locked(d, input.defer_virtual_on_lock)
                        && (cfg!(not(target_os = "macos")) || d.is_virtual != Some(true))
                })
            })
            .map(str::to_string)
            .unwrap_or_else(|| select_primary_physical_display_id(input.displays));
    }
    if !input.wants_virtual_display {
        return input
            .transferred_vd_id
            .filter(|vd_id| input.displays.iter().any(|d| d.id == *vd_id))
            .map(str::to_string)
            .unwrap_or_else(|| select_primary_physical_display_id(input.displays));
    }
    let (vp_phys_w, vp_phys_h, vp_scale) = input.vp_phys;
    input
        .transferred_vd_id
        .filter(|vd_id| input.displays.iter().any(|d| d.id == *vd_id))
        .map(str::to_string)
        .or_else(|| pick_best_snug_display(input.displays, vp_phys_w, vp_phys_h, vp_scale))
        .unwrap_or_else(|| select_primary_display_id(input.displays))
}

fn clamp_permissions_for_mode(mut perms: Permissions, mode: SessionMode) -> Permissions {
    match mode {
        SessionMode::Control => {}
        SessionMode::View => {
            perms.control = false;
            perms.terminal = false;
        }
        SessionMode::File => {
            perms.control = false;
            perms.audio = false;
            perms.terminal = false;
        }
        SessionMode::Terminal => {
            perms.control = false;
            perms.audio = false;
        }
    }
    perms
}

fn build_host_info_payload(
    state: &SharedHostState,
    displays: Vec<DisplayInfo>,
    active_display_id: &str,
    permissions: Permissions,
    quality: QualitySettings,
    lock_status: Option<ScreenLockStatus>,
    audio_enabled: bool,
) -> HostInfoPayload {
    let (device_name, allow_remote_unlock) = {
        let cfg = state.config.read().unwrap_or_else(|e| e.into_inner());
        (cfg.device_name.clone(), cfg.allow_remote_unlock)
    };
    let resolved_lock =
        lock_status.unwrap_or_else(|| state.screen_lock.detect_status(allow_remote_unlock));
    let resolved_active = if displays.iter().any(|d| d.id == active_display_id) {
        active_display_id.to_string()
    } else {
        select_primary_display_id(&displays)
    };
    let curtain_enabled = state.privacy_curtain.get().is_enabled();
    let (vd_supported, vd_driver, _, _) = state.virtual_display.status_snapshot();
    let snug_companion = detect_snug_companion_with_override(&displays, state.fake_snug_companion);

    let displays = state.advertised_displays(&displays);
    HostInfoPayload {
        fingerprint: state.fingerprint.clone(),
        name: device_name,
        platform: Platform::current(),
        displays,
        active_display_id: resolved_active,
        permissions,
        quality,
        audio: audio_enabled,
        capabilities: Some(HostCapabilities {
            virtual_display: vd_supported,
            virtual_display_driver: vd_driver,
            privacy_curtain: state.privacy_curtain.get().is_supported(),
            window_workbench: state.workbench.is_supported(),
            snug_companion,
            terminal: true,
            remote_unlock: Some(resolved_lock.can_unlock),
            winlogon_service: if cfg!(windows) {
                Some(is_windows_service_running())
            } else {
                None
            },
            app_launcher: if cfg!(windows)
                || state.fake_capture
                || state.workbench.is_app_launcher_supported()
            {
                Some(true)
            } else {
                None
            },
        }),
        privacy_curtain: Some(curtain_enabled),
    }
}

async fn build_host_info_payload_async(
    state: &Arc<SharedHostState>,
    displays: Vec<DisplayInfo>,
    active_display_id: String,
    permissions: Permissions,
    quality: QualitySettings,
    lock_status: Option<ScreenLockStatus>,
    audio_enabled: bool,
) -> HostInfoPayload {
    let st = Arc::clone(state);
    let displays_fallback = displays.clone();
    let active_fallback = active_display_id.clone();
    let quality_fallback = quality.clone();
    tokio::task::spawn_blocking(move || {
        build_host_info_payload(
            &st,
            displays,
            &active_display_id,
            permissions,
            quality,
            lock_status,
            audio_enabled,
        )
    })
    .await
    .unwrap_or_else(|_| {
        build_host_info_payload(
            state,
            displays_fallback,
            &active_fallback,
            permissions,
            quality_fallback,
            lock_status,
            audio_enabled,
        )
    })
}

fn send_control_msg(ctrl_tx: &mpsc::UnboundedSender<CtrlOutboundItem>, msg: &DirectControlMsg) {
    if let Ok(payload) = encode_json_vec(msg) {
        let _ = ctrl_tx.send(CtrlOutboundItem::Frame {
            channel: CHAN_CONTROL,
            payload,
        });
    }
}

pub(crate) struct IncomingWsMeta {
    pub peer_addr: SocketAddr,
    pub pre_auth_authenticated: Arc<AtomicBool>,
    pub pre_auth_budget: Arc<AtomicUsize>,
}

async fn handle_tcp_connection(
    stream: TcpStream,
    peer_addr: SocketAddr,
    state: Arc<SharedHostState>,
) {
    let Some((ws, pre_auth_authenticated, pre_auth_budget)) =
        peek_and_upgrade(stream, &state).await
    else {
        return;
    };
    handle_ws_connection(
        ws,
        IncomingWsMeta {
            peer_addr,
            pre_auth_authenticated,
            pre_auth_budget,
        },
        state,
    )
    .await;
}

pub(crate) async fn handle_ws_connection<S>(
    mut ws: WebSocketStream<S>,
    meta: IncomingWsMeta,
    state: Arc<SharedHostState>,
) where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let IncomingWsMeta {
        peer_addr,
        pre_auth_authenticated,
        pre_auth_budget,
    } = meta;

    // Step 1: Read plaintext JSON `ctl-hello`.
    let ctl_hello: CtlHello = loop {
        pre_auth_budget.store(PRE_AUTH_MAX_FRAME_BYTES + 1024, Ordering::Release);
        let Ok(Some(Ok(frame))) = tokio::time::timeout(Duration::from_secs(10), ws.next()).await
        else {
            let _ = ws.close(None).await;
            return;
        };
        match frame {
            Message::Text(txt) => {
                if txt.len() > PRE_AUTH_MAX_FRAME_BYTES {
                    let _ = ws.close(None).await;
                    return;
                }
                match serde_json::from_str::<CtlHello>(&txt) {
                    Ok(h) if h.proto == PROTOCOL_VERSION => break h,
                    _ => {
                        let _ = ws.close(None).await;
                        return;
                    }
                }
            }
            Message::Ping(p) | Message::Pong(p) => {
                if p.len() > PRE_AUTH_MAX_FRAME_BYTES {
                    let _ = ws.close(None).await;
                    return;
                }
                continue;
            }
            _ => {
                let _ = ws.close(None).await;
                return;
            }
        }
    };

    let (Ok(ctl_pk), Ok(ctl_nonce)) = (
        decode_base64_fixed::<32>(&ctl_hello.ephemeral_pk),
        decode_base64_fixed::<16>(&ctl_hello.nonce),
    ) else {
        let _ = ws.close(None).await;
        return;
    };

    // Step 2: Generate ephemeral X25519 + salt + Ed25519 transcript signature and send `host-hello`.
    let (host_eph_sk, host_eph_pk) = x25519_keypair();
    let host_nonce = random_bytes_16();
    let auth_salt = random_bytes_16();

    let Ok(shared_secret) = x25519_diffie_hellman(&host_eph_sk, &ctl_pk) else {
        let _ = ws.close(None).await;
        return;
    };
    let transcript = compute_transcript_hash(&ctl_pk, &ctl_nonce, &host_eph_pk, &host_nonce);
    let Ok(session_keys) =
        derive_session_keys(&shared_secret, &ctl_nonce, &host_nonce, &transcript)
    else {
        let _ = ws.close(None).await;
        return;
    };
    let signature = state.identity.sign(&transcript);

    let cfg_snap = state
        .config
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let mut methods = Vec::new();
    if cfg_snap.allow_incoming {
        if cfg_snap.accept_password {
            methods.push(AuthMethod::Password);
        }
        if cfg_snap.accept_approve {
            methods.push(AuthMethod::Approve);
        }
    }

    let host_hello = HostHello {
        t: HostHelloTag::HostHello,
        proto: PROTOCOL_VERSION,
        ephemeral_pk: encode_base64(&host_eph_pk),
        nonce: encode_base64(&host_nonce),
        identity_pk: encode_base64(&state.identity.public_bytes()),
        signature: encode_base64(&signature),
        host: HelloHostInfo {
            fingerprint: state.fingerprint.clone(),
            name: cfg_snap.device_name.clone(),
            platform: Platform::current(),
        },
        auth: HelloAuthParams {
            methods,
            salt: encode_base64(&auth_salt),
            iterations: PBKDF2_ITERATIONS,
        },
    };

    let Ok(hello_json) = serde_json::to_string(&host_hello) else {
        return;
    };
    if ws.send(Message::Text(hello_json)).await.is_err() {
        return;
    }

    // Step 3: Switch strictly to encrypted binary DirectionalCipher channels.
    let session_id = format!(
        "sess-{}-{}",
        now_epoch_ms(),
        SESSION_SEQ.fetch_add(1, Ordering::Relaxed)
    );
    let mut rx_cipher = DirectionalCipher::new(session_keys.c2h_key);
    let tx_cipher = DirectionalCipher::new(session_keys.h2c_key);

    let (ws_sink, mut ws_stream) = ws.split();
    let (ctrl_tx, ctrl_rx) = mpsc::unbounded_channel::<CtrlOutboundItem>();
    let (video_tx, video_rx) = mpsc::unbounded_channel::<Vec<u8>>();
    let (bulk_tx, bulk_rx) = mpsc::unbounded_channel::<BulkOutboundItem>();
    let audio_q = Arc::new(AudioOutboundQueue::new());
    let (writer_done_tx, mut writer_done_rx) = watch::channel(false);

    let writer_task = tokio::spawn(run_ws_writer(
        ws_sink,
        tx_cipher,
        OutboundChannels {
            ctrl_rx,
            video_rx,
            bulk_rx,
            audio_rx: Some(audio_q.clone()),
        },
        writer_done_tx,
    ));

    let (kick_tx, mut kick_rx) = watch::channel(false);

    struct SessionRecordDropGuard {
        state: Arc<SharedHostState>,
        session_id: String,
        disarmed: bool,
    }
    impl Drop for SessionRecordDropGuard {
        fn drop(&mut self) {
            if !self.disarmed {
                let _ = self.state.remove_session_record(&self.session_id);
            }
        }
    }
    let mut session_record_guard = SessionRecordDropGuard {
        state: state.clone(),
        session_id: session_id.clone(),
        disarmed: false,
    };

    let auth_outcome = run_auth_phase(
        &session_id,
        peer_addr,
        &ctl_hello.client,
        ctl_hello.mode,
        &auth_salt,
        &session_keys.auth_token,
        &mut ws_stream,
        &mut rx_cipher,
        &ctrl_tx,
        &kick_tx,
        &mut kick_rx,
        &mut writer_done_rx,
        &pre_auth_budget,
        &state,
    )
    .await;

    let (used_temp_password, revoke_resume) = match auth_outcome {
        AuthPhaseOutcome::Authenticated {
            used_temp_password,
            auth_kind,
            permissions,
            resume_token,
            superseded_session_id,
            resumed_privacy,
            user_wants_audio,
        } if !*kick_rx.borrow() && !*writer_done_rx.borrow() => {
            pre_auth_authenticated.store(true, Ordering::Release);
            let end_kind = run_authenticated_session(
                &session_id,
                peer_addr,
                ctl_hello.client,
                ctl_hello.mode,
                ctl_hello.viewport,
                ctl_hello.prefer_virtual_display,
                auth_kind,
                permissions,
                resume_token,
                superseded_session_id,
                resumed_privacy,
                user_wants_audio,
                &mut ws_stream,
                &mut rx_cipher,
                &ctrl_tx,
                &video_tx,
                &bulk_tx,
                &audio_q,
                &kick_tx,
                &mut kick_rx,
                &mut writer_done_rx,
                &state,
            )
            .await;
            (used_temp_password, end_kind == SessionEndKind::Explicit)
        }
        AuthPhaseOutcome::Authenticated {
            used_temp_password, ..
        } => {
            state.auth.cancel_approval(&session_id);
            (used_temp_password, true)
        }
        AuthPhaseOutcome::Failed => {
            state.auth.cancel_approval(&session_id);
            let _ = state.remove_session_record(&session_id);
            (false, true)
        }
    };

    // Unconditional teardown (handles clean Hangup, AEAD error, liveness timeout, AND abrupt socket drop!).
    let st_cleanup = state.clone();
    let sid_cleanup = session_id.clone();
    let end_action = tokio::task::spawn_blocking(move || {
        cleanup_session(&sid_cleanup, used_temp_password, revoke_resume, &st_cleanup)
    })
    .await
    .ok()
    .flatten();
    session_record_guard.disarmed = true;
    if let Some(action) = end_action {
        apply_session_end_action(action, &state);
    }
    let _ = ctrl_tx.send(CtrlOutboundItem::Close);
    audio_q.close();
    drop(video_tx);
    drop(bulk_tx);
    drop(ctrl_tx);
    crate::ws_close::finish_ws_writer_and_close_handshake(
        writer_task,
        &mut ws_stream,
        state.subscribe_shutdown(),
    )
    .await;
}

enum AuthPhaseOutcome {
    Authenticated {
        used_temp_password: bool,
        auth_kind: SessionAuthKind,
        permissions: Permissions,
        resume_token: String,
        superseded_session_id: Option<String>,
        resumed_privacy: Option<ResumedPrivacyState>,
        user_wants_audio: bool,
    },
    Failed,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SessionEndKind {
    Explicit,
    Drop,
}

fn effective_loop_guard_fail_reason(
    reason: AuthFailReason,
    client_info: &HelloClientInfo,
) -> AuthFailReason {
    // Older clients strictly whitelist AuthFailReason in guards.ts and drop unknown
    // variants (causing timeout hangs). Only emit new guard variants when the client
    // proved support by supplying a valid `hostFingerprint` in CtlHello.
    if client_info.normalized_host_fingerprint().is_some() {
        reason
    } else {
        AuthFailReason::Rejected
    }
}

fn send_auth_error(
    out_tx: &mpsc::UnboundedSender<CtrlOutboundItem>,
    reason: AuthFailReason,
    retry: bool,
    remaining: Option<u32>,
) {
    send_control_msg(
        out_tx,
        &DirectControlMsg::AuthResult {
            ok: false,
            permissions: None,
            host_info: None,
            reason: Some(reason),
            retry: Some(retry),
            remaining,
            resume_token: None,
        },
    );
}

#[allow(clippy::too_many_arguments)]
async fn run_auth_phase<S>(
    session_id: &str,
    peer_addr: SocketAddr,
    client_info: &HelloClientInfo,
    mode: SessionMode,
    auth_salt: &[u8; 16],
    auth_token: &[u8; 32],
    ws_stream: &mut S,
    rx_cipher: &mut DirectionalCipher,
    out_tx: &mpsc::UnboundedSender<CtrlOutboundItem>,
    kick_tx: &watch::Sender<bool>,
    kick_rx: &mut watch::Receiver<bool>,
    writer_done_rx: &mut watch::Receiver<bool>,
    pre_auth_budget: &Arc<AtomicUsize>,
    state: &Arc<SharedHostState>,
) -> AuthPhaseOutcome
where
    S: futures_util::Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin,
{
    let peer_ip: IpAddr = peer_addr.ip();
    if let Some(reason) = state.check_loop_guard(client_info, mode) {
        send_auth_error(out_tx, reason, false, None);
        return AuthPhaseOutcome::Failed;
    }
    let auth_deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    let mut shutdown_rx = state.subscribe_shutdown();

    loop {
        if *kick_rx.borrow() || *writer_done_rx.borrow() || state.is_shutting_down() {
            return AuthPhaseOutcome::Failed;
        }
        let rem = auth_deadline.saturating_duration_since(tokio::time::Instant::now());
        if rem.is_zero() {
            return AuthPhaseOutcome::Failed;
        }

        pre_auth_budget.store(PRE_AUTH_MAX_FRAME_BYTES + 1024, Ordering::Release);
        let next_item = tokio::select! {
            _ = wait_watch_true(&mut shutdown_rx) => return AuthPhaseOutcome::Failed,
            _ = wait_watch_true(kick_rx) => return AuthPhaseOutcome::Failed,
            _ = wait_watch_true(writer_done_rx) => return AuthPhaseOutcome::Failed,
            res = tokio::time::timeout(rem, ws_stream.next()) => {
                match res {
                    Ok(Some(Ok(msg))) => msg,
                    _ => return AuthPhaseOutcome::Failed,
                }
            }
        };

        let raw = match next_item {
            Message::Binary(b) => {
                if b.len() > PRE_AUTH_MAX_FRAME_BYTES {
                    return AuthPhaseOutcome::Failed;
                }
                b
            }
            Message::Ping(p) | Message::Pong(p) => {
                if p.len() > PRE_AUTH_MAX_FRAME_BYTES {
                    return AuthPhaseOutcome::Failed;
                }
                continue;
            }
            _ => return AuthPhaseOutcome::Failed,
        };

        // Any AEAD failure or sequence mismatch MUST immediately close the WebSocket!
        let Ok((channel, plaintext)) = rx_cipher.open(&raw) else {
            return AuthPhaseOutcome::Failed;
        };
        if channel != CHAN_CONTROL {
            return AuthPhaseOutcome::Failed;
        }
        let Ok(ctrl) = decode_json_slice::<DirectControlMsg>(&plaintext) else {
            return AuthPhaseOutcome::Failed;
        };

        let cfg = state
            .config
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if !cfg.allow_incoming {
            send_auth_error(out_tx, AuthFailReason::Disabled, false, None);
            return AuthPhaseOutcome::Failed;
        }

        match ctrl {
            DirectControlMsg::Ping { ts } => {
                send_control_msg(out_tx, &DirectControlMsg::Pong { ts });
            }
            DirectControlMsg::Hangup { .. } => {
                return AuthPhaseOutcome::Failed;
            }
            DirectControlMsg::AuthResume { token } => {
                if !cfg.accept_password && !cfg.accept_approve {
                    send_auth_error(out_tx, AuthFailReason::Rejected, true, None);
                    continue;
                }
                if let Some(resumed) = state.resume_store.redeem_and_rotate(
                    &token,
                    session_id,
                    &client_info.id,
                    mode,
                    cfg.default_permissions,
                ) {
                    let clamped = clamp_permissions_for_mode(resumed.permissions, mode);
                    return AuthPhaseOutcome::Authenticated {
                        used_temp_password: resumed.used_temp_password,
                        auth_kind: resumed.auth_kind,
                        permissions: clamped,
                        resume_token: resumed.new_token,
                        superseded_session_id: Some(resumed.previous_session_id),
                        resumed_privacy: resumed.privacy_state,
                        user_wants_audio: resumed.user_wants_audio,
                    };
                }
                send_auth_error(out_tx, AuthFailReason::Rejected, true, None);
            }
            DirectControlMsg::AuthPassword { proof } => {
                if !cfg.accept_password {
                    send_auth_error(out_tx, AuthFailReason::Disabled, false, None);
                    return AuthPhaseOutcome::Failed;
                }

                let rem = auth_deadline.saturating_duration_since(tokio::time::Instant::now());
                if rem.is_zero() {
                    return AuthPhaseOutcome::Failed;
                }
                let pbkdf2_permit = tokio::select! {
                    _ = wait_watch_true(&mut shutdown_rx) => return AuthPhaseOutcome::Failed,
                    _ = wait_watch_true(kick_rx) => return AuthPhaseOutcome::Failed,
                    _ = wait_watch_true(writer_done_rx) => return AuthPhaseOutcome::Failed,
                    res = tokio::time::timeout(rem, state.pre_auth_pbkdf2_sem.clone().acquire_owned()) => {
                        match res {
                            Ok(Ok(permit)) => permit,
                            _ => return AuthPhaseOutcome::Failed,
                        }
                    }
                };

                let auth_mgr = state.auth.clone();
                let salt_copy = *auth_salt;
                let token_copy = *auth_token;
                let outcome = tokio::task::spawn_blocking(move || {
                    auth_mgr.verify_password_blocking(
                        peer_ip,
                        &salt_copy,
                        PBKDF2_ITERATIONS,
                        &token_copy,
                        &proof,
                    )
                })
                .await
                .unwrap_or(PasswordOutcome::Locked);
                drop(pbkdf2_permit);

                match outcome {
                    PasswordOutcome::Success { used_temp } => {
                        let clamped = clamp_permissions_for_mode(cfg.default_permissions, mode);
                        let auth_kind = if used_temp {
                            SessionAuthKind::TempPassword
                        } else {
                            SessionAuthKind::UnattendedCredential
                        };
                        let resume_token = state.resume_store.issue_fresh_with_auth_kind(
                            session_id,
                            &client_info.id,
                            mode,
                            clamped,
                            used_temp,
                            auth_kind,
                        );
                        return AuthPhaseOutcome::Authenticated {
                            used_temp_password: used_temp,
                            auth_kind,
                            permissions: clamped,
                            resume_token,
                            superseded_session_id: None,
                            resumed_privacy: None,
                            user_wants_audio: true,
                        };
                    }
                    PasswordOutcome::BadPassword { remaining } => {
                        send_auth_error(out_tx, AuthFailReason::BadPassword, true, Some(remaining));
                    }
                    PasswordOutcome::Locked => {
                        send_auth_error(out_tx, AuthFailReason::Locked, false, Some(0));
                        return AuthPhaseOutcome::Failed;
                    }
                }
            }
            DirectControlMsg::AuthApprove => {
                if !cfg.accept_approve {
                    send_auth_error(out_tx, AuthFailReason::Disabled, false, None);
                    return AuthPhaseOutcome::Failed;
                }

                if cfg.auto_accept {
                    let clamped = clamp_permissions_for_mode(cfg.default_permissions, mode);
                    let resume_token = state.resume_store.issue_fresh_with_auth_kind(
                        session_id,
                        &client_info.id,
                        mode,
                        clamped,
                        false,
                        SessionAuthKind::UnattendedCredential,
                    );
                    return AuthPhaseOutcome::Authenticated {
                        used_temp_password: false,
                        auth_kind: SessionAuthKind::UnattendedCredential,
                        permissions: clamped,
                        resume_token,
                        superseded_session_id: None,
                        resumed_privacy: None,
                        user_wants_audio: true,
                    };
                }

                let started_at = now_epoch_ms();
                let expires_at = started_at + (APPROVAL_TIMEOUT.as_millis() as u64);
                let mut approval_rx = state.auth.register_approval(session_id);
                let approval_deadline = tokio::time::Instant::now() + APPROVAL_TIMEOUT;

                state.upsert_session_record(
                    ActiveHostSession {
                        session_id: session_id.to_string(),
                        controller: client_info.clone(),
                        remote_addr: peer_addr.to_string(),
                        mode,
                        started_at,
                        state: "awaiting-approval".to_string(),
                    },
                    out_tx.clone(),
                    kick_tx.clone(),
                    false,
                    Permissions {
                        control: false,
                        clipboard: false,
                        files: false,
                        audio: false,
                        terminal: false,
                    },
                    String::new(),
                    false,
                    None,
                    None,
                    SessionAuthKind::InteractiveApproval,
                    false,
                    false,
                );

                state.emit_event(HostRuntimeEvent::IncomingApproval {
                    session_id: session_id.to_string(),
                    client_id: client_info.id.clone(),
                    client_name: client_info.name.clone(),
                    client_platform: client_info.platform,
                    mode,
                    remote_addr: peer_addr.to_string(),
                    expires_at,
                });

                let decision = loop {
                    if *kick_rx.borrow() || *writer_done_rx.borrow() {
                        break Err(AuthFailReason::Rejected);
                    }
                    if state.is_shutting_down() {
                        break Err(AuthFailReason::Disabled);
                    }
                    tokio::select! {
                        _ = wait_watch_true(&mut shutdown_rx) => break Err(AuthFailReason::Disabled),
                        _ = wait_watch_true(kick_rx) => break Err(AuthFailReason::Rejected),
                        _ = wait_watch_true(writer_done_rx) => break Err(AuthFailReason::Rejected),
                        _ = tokio::time::sleep_until(approval_deadline) => break Err(AuthFailReason::Timeout),
                        res = &mut approval_rx => {
                            break match res {
                                Ok(true) => Ok(()),
                                Ok(false) | Err(_) => Err(AuthFailReason::Rejected),
                            };
                        }
                        ws_item = ws_stream.next() => {
                            pre_auth_budget.store(PRE_AUTH_MAX_FRAME_BYTES + 1024, Ordering::Release);
                            match ws_item {
                                Some(Ok(Message::Ping(p))) | Some(Ok(Message::Pong(p)))
                                    if p.len() <= PRE_AUTH_MAX_FRAME_BYTES =>
                                {
                                    continue
                                }
                                Some(Ok(Message::Binary(b)))
                                    if b.len() <= PRE_AUTH_MAX_FRAME_BYTES =>
                                {
                                    let Ok((ch, pt)) = rx_cipher.open(&b) else {
                                        state.auth.cancel_approval(session_id);
                                        return AuthPhaseOutcome::Failed;
                                    };
                                    if ch == CHAN_CONTROL {
                                        if let Ok(DirectControlMsg::Ping { ts }) = decode_json_slice::<DirectControlMsg>(&pt) {
                                            send_control_msg(out_tx, &DirectControlMsg::Pong { ts });
                                            continue;
                                        }
                                    }
                                    state.auth.cancel_approval(session_id);
                                    return AuthPhaseOutcome::Failed;
                                }
                                _ => {
                                    state.auth.cancel_approval(session_id);
                                    return AuthPhaseOutcome::Failed;
                                }
                            }
                        }
                    }
                };

                state.auth.cancel_approval(session_id);

                match decision {
                    Ok(()) => {
                        let fresh_perms = state
                            .config
                            .read()
                            .unwrap_or_else(|e| e.into_inner())
                            .default_permissions;
                        let clamped = clamp_permissions_for_mode(fresh_perms, mode);
                        let resume_token = state.resume_store.issue_fresh_with_auth_kind(
                            session_id,
                            &client_info.id,
                            mode,
                            clamped,
                            false,
                            SessionAuthKind::InteractiveApproval,
                        );
                        return AuthPhaseOutcome::Authenticated {
                            used_temp_password: false,
                            auth_kind: SessionAuthKind::InteractiveApproval,
                            permissions: clamped,
                            resume_token,
                            superseded_session_id: None,
                            resumed_privacy: None,
                            user_wants_audio: true,
                        };
                    }
                    Err(reason) => {
                        send_auth_error(out_tx, reason, false, None);
                        return AuthPhaseOutcome::Failed;
                    }
                }
            }
            _ => {
                return AuthPhaseOutcome::Failed;
            }
        }
    }
}

fn convert_hello_viewport(vp: Option<ClientViewportInfo>) -> Option<ClientViewport> {
    let vp = vp?;
    if vp.width == 0
        || vp.height == 0
        || !vp.scale_factor.is_finite()
        || vp.scale_factor <= 0.25
    {
        return None;
    }
    Some(ClientViewport {
        width: vp.width.clamp(240, 7680),
        height: vp.height.clamp(240, 7680),
        scale_factor: vp.scale_factor.clamp(0.5, 4.0),
    })
}

#[allow(clippy::too_many_arguments)]
async fn run_authenticated_session<S>(
    session_id: &str,
    peer_addr: SocketAddr,
    client_info: HelloClientInfo,
    mode: SessionMode,
    hello_viewport: Option<ClientViewportInfo>,
    hello_prefer_virtual_display: Option<bool>,
    auth_kind: SessionAuthKind,
    permissions: Permissions,
    resume_token: String,
    superseded_session_id: Option<String>,
    resumed_privacy: Option<ResumedPrivacyState>,
    user_wants_audio: bool,
    ws_stream: &mut S,
    rx_cipher: &mut DirectionalCipher,
    ctrl_tx: &mpsc::UnboundedSender<CtrlOutboundItem>,
    video_tx: &mpsc::UnboundedSender<Vec<u8>>,
    bulk_tx: &mpsc::UnboundedSender<BulkOutboundItem>,
    audio_q: &Arc<AudioOutboundQueue>,
    kick_tx: &watch::Sender<bool>,
    kick_rx: &mut watch::Receiver<bool>,
    writer_done_rx: &mut watch::Receiver<bool>,
    state: &Arc<SharedHostState>,
) -> SessionEndKind
where
    S: futures_util::Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin,
{
    if let Some(reason) = state.check_loop_guard(&client_info, mode) {
        send_auth_error(ctrl_tx, reason, false, None);
        return SessionEndKind::Explicit;
    }
    let client_platform = client_info.platform;
    let permissions = clamp_permissions_for_mode(permissions, mode);
    let is_control = mode == SessionMode::Control && permissions.control;
    let initial_viewport = if is_control {
        convert_hello_viewport(hello_viewport)
    } else {
        None
    };
    let (vp_phys_w, vp_phys_h, vp_scale) = initial_viewport
        .as_ref()
        .map(viewport_to_physical)
        .unwrap_or((0, 0, 1.0));

    let st_for_init = state.clone();
    let observe_windows = matches!(mode, SessionMode::Control | SessionMode::View);
    let (mut initial_displays, initial_lock_status, privacy_ctx) =
        tokio::task::spawn_blocking(move || {
            let displays = st_for_init.refresh_displays_blocking();
            if observe_windows {
                st_for_init.window_restore.observe_physical_windows(&displays);
            }
            let allow_unlock = st_for_init
                .config
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .allow_remote_unlock;
            let lock_status = st_for_init.screen_lock.detect_status(allow_unlock);
            let ctx = collect_session_privacy_context(
                st_for_init.fake_capture,
                auth_kind,
                lock_status.locked,
                st_for_init.remote_input.since_last_remote_input_secs(),
            );
            (displays, lock_status, ctx)
        })
        .await
        .unwrap_or_else(|_| {
            let allow_unlock = state
                .config
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .allow_remote_unlock;
            let lock_status = ScreenLockStatus {
                locked: false,
                can_unlock: allow_unlock,
                requires_service: if cfg!(windows) { Some(false) } else { None },
            };
            let ctx = collect_session_privacy_context(
                state.fake_capture,
                auth_kind,
                lock_status.locked,
                state.remote_input.since_last_remote_input_secs(),
            );
            (state.cached_displays(), lock_status, ctx)
        });

    let peer_ip_str = peer_addr.ip().to_string();
    let mut transferred_vd_id = None;
    let mut transferred_privacy = false;
    let mut prev_unattended_curtain = false;
    let mut prev_local_exit = false;
    if is_control {
        if let Some(ref prev_sid) = superseded_session_id {
            if state.virtual_display.transfer_session(prev_sid, session_id) {
                transferred_vd_id = state.virtual_display.session_display_id(session_id);
            }
            if state
                .privacy_curtain
                .get()
                .transfer_session(prev_sid, session_id)
            {
                transferred_privacy = true;
            } else if let Some(rp) = resumed_privacy {
                state.privacy_curtain.get().restore_resumed_session(
                    session_id,
                    rp.auto_decision,
                    rp.override_val,
                );
                transferred_privacy = true;
            }
            let prev_flags = {
                let guard = state.sessions.lock().unwrap_or_else(|e| e.into_inner());
                guard.get(prev_sid).map(|r| {
                    (
                        r.unattended_curtain_activated,
                        r.local_emergency_exit_triggered,
                    )
                })
            };
            if let Some((u, l)) = prev_flags {
                prev_unattended_curtain = u;
                prev_local_exit = l;
            } else if let Some(rp) = resumed_privacy {
                prev_unattended_curtain = rp.unattended_curtain_activated;
                prev_local_exit = rp.local_emergency_exit_triggered;
            }
        }
    }

    let initial_wants_virtual_display = is_control
        && (transferred_vd_id.is_some()
            || resolve_initial_wants_virtual_display(
                mode,
                client_info.platform,
                hello_prefer_virtual_display,
            ));

    let mut initial_display_id = select_initial_display_id(&InitialDisplaySelectInput {
        is_control,
        is_locked: initial_lock_status.locked,
        defer_virtual_on_lock: cfg!(windows) && !state.fake_capture,
        wants_virtual_display: initial_wants_virtual_display,
        transferred_vd_id: transferred_vd_id.as_deref(),
        displays: &initial_displays,
        vp_phys: (vp_phys_w, vp_phys_h, vp_scale),
    });

    let observed_display_id = if matches!(mode, SessionMode::File | SessionMode::Terminal) {
        String::new()
    } else {
        initial_display_id.clone()
    };
    let control_lock_update = if is_control {
        if initial_lock_status.locked {
            Some(true)
        } else if superseded_session_id.is_none() {
            Some(false)
        } else {
            None
        }
    } else {
        None
    };

    let (inherited_unattended_curtain, inherited_auto_curtain, inherited_manual_curtain_on) =
        if is_control && superseded_session_id.is_none() {
            let active_control_sids: Vec<(String, bool, bool)> = {
                let guard = state.sessions.lock().unwrap_or_else(|e| e.into_inner());
                guard
                    .iter()
                    .filter(|(sid, r)| {
                        sid.as_str() != session_id
                            && r.authenticated
                            && r.summary.mode == SessionMode::Control
                            && r.permissions.control
                    })
                    .map(|(sid, r)| {
                        (
                            sid.clone(),
                            r.unattended_curtain_activated,
                            r.local_emergency_exit_triggered,
                        )
                    })
                    .collect()
            };
            let curtain_mgr = state.privacy_curtain();
            let mut unattended = false;
            let mut auto_on = false;
            let mut manual_on = false;
            for (sid, rec_unattended, local_exit) in active_control_sids {
                if rec_unattended {
                    unattended = true;
                }
                if !local_exit {
                    let (auto_dec, ov) = curtain_mgr.session_privacy_snapshot(&sid);
                    if ov != Some(false) {
                        if auto_dec == Some(true) {
                            auto_on = true;
                        }
                        if ov == Some(true) {
                            manual_on = true;
                        }
                    }
                }
            }
            (unattended, auto_on, manual_on)
        } else {
            (false, false, false)
        };

    let attached_curtain = if is_control {
        let curtain_mgr = state.privacy_curtain();
        let res = curtain_mgr.attach_control_session_with_context(session_id, &privacy_ctx);
        if let Some(inherited_active) = curtain_mgr.inherit_active_protection(
            session_id,
            inherited_auto_curtain,
            inherited_manual_curtain_on,
        ) {
            Some((inherited_active, res.1 || inherited_active != res.0))
        } else {
            Some(res)
        }
    } else {
        None
    };

    let unattended_curtain_activated = if !is_control {
        false
    } else if transferred_privacy {
        prev_unattended_curtain
    } else {
        let curtain = state.privacy_curtain.get();
        (curtain.policy() == PrivacyCurtainPolicy::Auto
            && evaluate_auto_privacy(&privacy_ctx)
            && curtain.is_session_effective(session_id))
            || inherited_unattended_curtain
    };
    let local_emergency_exit_triggered = if is_control && transferred_privacy {
        prev_local_exit
    } else {
        false
    };

    if let Err(reason) = state.try_upsert_authenticated_session_record(
        ActiveHostSession {
            session_id: session_id.to_string(),
            controller: client_info,
            remote_addr: peer_addr.to_string(),
            mode,
            started_at: now_epoch_ms(),
            state: "connected".to_string(),
        },
        ctrl_tx.clone(),
        kick_tx.clone(),
        permissions,
        observed_display_id,
        initial_wants_virtual_display,
        control_lock_update,
        initial_viewport.clone(),
        auth_kind,
        unattended_curtain_activated,
        local_emergency_exit_triggered,
    ) {
        send_auth_error(ctrl_tx, reason, false, None);
        return SessionEndKind::Explicit;
    }
    if is_control {
        state.preempt_other_control_sessions(session_id, superseded_session_id.as_deref());
    }
    state.sync_snug_observation();

    if let Some((curtain_active, true)) = attached_curtain {
        state.emit_event(HostRuntimeEvent::PrivacyCurtainChanged {
            enabled: curtain_active,
        });
        state.emit_event(HostRuntimeEvent::VirtualDisplayChanged {
            status: state.virtual_display_status(),
        });
        state.broadcast_control(
            &DirectControlMsg::PrivacyState {
                enabled: curtain_active,
            },
            Some(session_id),
        );
    }

    if matches!(mode, SessionMode::Control | SessionMode::View) {
        let st_wake = state.clone();
        let locked_init = initial_lock_status.locked;
        drop(tokio::task::spawn_blocking(move || {
            if locked_init || st_wake.is_display_asleep() {
                st_wake.wake_display();
                st_wake.window_restore.schedule_compositor_heal();
            }
        }));
    }

    if initial_wants_virtual_display
        && matches!(mode, SessionMode::Control | SessionMode::View)
        && cfg!(target_os = "macos")
        && !state.fake_capture
        && is_snug_installed()
    {
        if is_control && initial_viewport.is_some() && !initial_lock_status.locked {
            let st_snug = state.clone();
            let sid_snug = session_id.to_string();
            let prev_displays = initial_displays.clone();
            let prev_id = initial_display_id.clone();
            if let Ok((polled_displays, polled_id)) = tokio::task::spawn_blocking(move || {
                let snug_was_running = is_snug_running();
                let _ = ensure_snug_companion_running();
                let mut cur_displays = prev_displays;
                let snug_configured = load_snug_configured_screens();
                let is_ready = |d: &DisplayInfo| {
                    is_snug_display(d)
                        && is_snug_class_compatible(d, vp_phys_w, vp_phys_h, vp_scale)
                        && is_snug_display_mode_settled(d, &snug_configured)
                };
                let poll_plan = compute_snug_poll_plan(&SnugPollInput {
                    displays: &cur_displays,
                    configured: &snug_configured,
                    target_phys_w: vp_phys_w,
                    target_phys_h: vp_phys_h,
                    target_scale: vp_scale,
                    snug_was_running,
                });
                if !cur_displays.iter().any(is_ready) && poll_plan.handshake_polls > 0 {
                    for _ in 0..poll_plan.handshake_polls {
                        std::thread::sleep(Duration::from_millis(75));
                        let polled = st_snug.refresh_displays_blocking();
                        let ready = polled.iter().any(is_ready);
                        cur_displays = polled;
                        if ready {
                            std::thread::sleep(Duration::from_millis(60));
                            cur_displays = st_snug.refresh_displays_blocking();
                            break;
                        }
                    }
                }
                let next_id =
                    pick_best_snug_display(&cur_displays, vp_phys_w, vp_phys_h, vp_scale)
                        .unwrap_or_else(|| select_primary_display_id(&cur_displays));
                if next_id != prev_id {
                    st_snug.set_session_active_display(&sid_snug, next_id.clone());
                    st_snug.sync_snug_observation();
                } else {
                    st_snug.sync_macos_dock_autohide();
                    st_snug.sync_windows_virtual_taskbar();
                }
                st_snug.window_restore.schedule_compositor_heal();
                (cur_displays, next_id)
            })
            .await
            {
                initial_displays = polled_displays;
                initial_display_id = polled_id;
            }
        } else {
            drop(tokio::task::spawn_blocking(ensure_snug_companion_running));
        }
    }

    let initial_is_snug = initial_displays
        .iter()
        .any(|d| d.id == initial_display_id && is_snug_display(d));
    let initial_is_virtual = initial_displays.iter().any(|d| {
        d.id == initial_display_id && (d.is_virtual == Some(true) || is_snug_display(d))
    });
    let mut quality_rx = state.subscribe_quality();
    let initial_quality = quality_rx.borrow_and_update().clone();
    let mut share_audio_rx = state.subscribe_share_audio();
    let share_audio_on = *share_audio_rx.borrow_and_update();
    let effective_audio_permitted =
        !matches!(mode, SessionMode::File | SessionMode::Terminal)
            && permissions.audio
            && share_audio_on;
    let mut effective_permissions = permissions;
    effective_permissions.audio = effective_audio_permitted;
    let initial_audio_enabled = effective_audio_permitted && user_wants_audio;

    let host_info = build_host_info_payload_async(
        state,
        initial_displays.clone(),
        initial_display_id.clone(),
        effective_permissions,
        initial_quality.clone(),
        Some(initial_lock_status),
        initial_audio_enabled,
    )
    .await;
    let initial_snug_companion = host_info
        .capabilities
        .as_ref()
        .is_some_and(|c| c.snug_companion);

    if !matches!(mode, SessionMode::File | SessionMode::Terminal) {
        let st_wake = state.clone();
        tokio::task::spawn_blocking(move || {
            let was_asleep = st_wake.is_display_asleep();
            st_wake.wake_display();
            st_wake.sync_session_keep_awake_blocking();
            if was_asleep {
                st_wake.window_restore.schedule_compositor_heal();
            }
        });
    }
    if let Some(prev_sid) = superseded_session_id {
        state.supersede_session(&prev_sid);
    }

    send_control_msg(
        ctrl_tx,
        &DirectControlMsg::AuthResult {
            ok: true,
            permissions: Some(effective_permissions),
            host_info: Some(host_info),
            reason: None,
            retry: None,
            remaining: None,
            resume_token: Some(resume_token),
        },
    );

    if initial_lock_status.locked {
        send_control_msg(
            ctrl_tx,
            &DirectControlMsg::ScreenLockState {
                locked: true,
                can_unlock: initial_lock_status.can_unlock,
                requires_service: initial_lock_status.requires_service,
                remaining_attempts: Some(state.screen_lock.remaining_attempts(&peer_ip_str)),
            },
        );
    }

    if cfg!(target_os = "macos")
        && !state.fake_capture
        && !matches!(mode, SessionMode::File | SessionMode::Terminal)
    {
        let screen_missing = !iwr_capture::macos_screen_capture_permitted();
        let accessibility_missing = mode == SessionMode::Control
            && permissions.control
            && !iwr_input::macos_accessibility_permitted();
        if accessibility_missing {
            send_control_msg(
                ctrl_tx,
                &DirectControlMsg::Notice {
                    level: NoticeLevel::Warn,
                    code: "macos_permission_accessibility".to_string(),
                    text: "远端 Mac 尚未授予「辅助功能」权限，暂时无法控制鼠标和键盘（请在 Mac 端 iwRemote 主界面授权或重置权限）".to_string(),
                },
            );
        }
        if screen_missing || accessibility_missing {
            state.emit_event(HostRuntimeEvent::MacosPermissionNeeded {
                screen_missing,
                accessibility_missing,
            });
        }
    }

    let video_state = Arc::new(SessionVideoState {
        session_id: session_id.to_string(),
        peer_ip: peer_ip_str,
        client_platform,
        session_mode: mode,
        permissions,
        active_display_id: RwLock::new(initial_display_id),
        active_is_virtual: AtomicBool::new(initial_is_virtual),
        last_announced_displays: Mutex::new(initial_displays),
        user_selected_display: AtomicBool::new(false),
        wants_virtual_display: AtomicBool::new(initial_wants_virtual_display),
        snug_switched: AtomicBool::new(initial_is_snug),
        last_snug_companion: AtomicBool::new(initial_snug_companion),
        session_started_at: Instant::now(),
        controller_viewport: Mutex::new(initial_viewport),
        user_overrode_quality: AtomicBool::new(false),
        can_control: mode == SessionMode::Control && permissions.control,
        can_terminal: permissions.terminal
            && matches!(mode, SessionMode::Terminal | SessionMode::Control),
        quality: RwLock::new(initial_quality),
        tiled_codec: AtomicBool::new(false),
        h264_codec: AtomicBool::new(false),
        max_inflight: AtomicU32::new(MAX_INFLIGHT_VIDEO_FRAMES as u32),
        lossless_settle: AtomicBool::new(false),
        cursor_shape_enabled: AtomicBool::new(false),
        text_focus_enabled: AtomicBool::new(false),
        text_focus_gen: AtomicU64::new(0),
        text_focus_pointer: Mutex::new(TextFocusPointerState::default()),
        user_wants_audio: AtomicBool::new(user_wants_audio),
        audio_enabled: AtomicBool::new(initial_audio_enabled),
        sent_frame_seq: AtomicU32::new(0),
        acked_frame_seq: AtomicU32::new(0),
        inflight_motion: AtomicU32::new(0),
        last_frame_pixels: AtomicU64::new(0),
        output_scale_permille: AtomicU16::new(1000),
        force_refresh: AtomicBool::new(true),
        display_reconcile_epoch: AtomicU64::new(0),
        display_commit_lock: Arc::new(Mutex::new(())),
        screen_locked: AtomicBool::new(initial_lock_status.locked),
        last_capture_err_ms: AtomicU64::new(0),
        last_input_wake_ms: AtomicU64::new(0),
        capture_shot_inflight: Arc::new(AtomicUsize::new(0)),
        wake_notify: Notify::new(),
        auth_dialog_wake: Notify::new(),
        abr: Mutex::new(AbrController::new()),
    });

    state.diag_log.log_event(
        "session_connect",
        &format!(
            "sid={session_id} platform={:?} mode={:?} audio={}",
            client_platform, mode, initial_audio_enabled
        ),
    );
    if initial_audio_enabled {
        state.diag_log.log_event(
            "audio_state",
            &format!("sid={session_id} active=true reason=init"),
        );
    }

    let (stop_tx, stop_rx) = watch::channel(false);

    let (display_tx, mut display_rx) = mpsc::unbounded_channel::<DisplayTask>();
    let disp_sid = session_id.to_string();
    let disp_vs = video_state.clone();
    let disp_ctrl_tx = ctrl_tx.clone();
    let disp_state = state.clone();
    let disp_stop_rx = stop_rx.clone();
    let display_handle = tokio::spawn(async move {
        while let Some(task) = display_rx.recv().await {
            if *disp_stop_rx.borrow() || disp_state.is_shutting_down() {
                break;
            }
            execute_display_task(
                &disp_sid,
                task,
                &disp_vs,
                &disp_ctrl_tx,
                &disp_state,
                &disp_stop_rx,
            )
            .await;
        }
    });

    let (workbench_tx, mut workbench_rx) = mpsc::unbounded_channel::<WorkbenchTask>();
    let wb_state = state.clone();
    let wb_ctrl_tx = ctrl_tx.clone();
    let workbench_handle = tokio::spawn(async move {
        while let Some(task) = workbench_rx.recv().await {
            match task {
                WorkbenchTask::List { req_id, active_id } => {
                    let st = wb_state.clone();
                    let res = tokio::task::spawn_blocking(move || {
                        let displays = st.cached_displays();
                        let (active_bounds, _) = st.resolve_workbench_bounds(&active_id, &displays);
                        st.workbench.list_windows_with_context(
                            Some(active_bounds),
                            &displays,
                            &st.window_restore,
                        )
                    })
                    .await;
                    let reply = match res {
                        Ok(Ok(windows)) => DirectControlMsg::WindowListResult {
                            req_id,
                            windows: Some(windows),
                            error: None,
                        },
                        Ok(Err(err)) => DirectControlMsg::WindowListResult {
                            req_id,
                            windows: None,
                            error: Some(err),
                        },
                        Err(err) => DirectControlMsg::WindowListResult {
                            req_id,
                            windows: None,
                            error: Some(format!("workbench task failed: {err}")),
                        },
                    };
                    send_control_msg(&wb_ctrl_tx, &reply);
                }
                WorkbenchTask::Action {
                    window_id,
                    action,
                    active_id,
                } => {
                    let st = wb_state.clone();
                    let _ = tokio::task::spawn_blocking(move || {
                        let displays = st.refresh_displays_blocking();
                        if !matches!(
                            action,
                            WindowWorkbenchAction::Restore | WindowWorkbenchAction::Close
                        ) {
                            st.window_restore.observe_physical_windows(&displays);
                            st.window_restore
                                .record_before_mutation(&window_id, &displays);
                        }
                        let (bounds, is_virt_or_cropped) =
                            st.resolve_workbench_bounds(&active_id, &displays);
                        st.workbench.perform_action_with_context(
                            bounds,
                            is_virt_or_cropped,
                            &window_id,
                            action,
                            Some(&st.window_restore),
                            &displays,
                        )
                    })
                    .await;
                }
            }
        }
    });

    let audio_forward_handle = if !matches!(mode, SessionMode::File | SessionMode::Terminal) {
        let mut rx = state.audio_hub.subscribe();
        let q = audio_q.clone();
        let vs = video_state.clone();
        let st = state.clone();
        let mut a_stop_rx = stop_rx.clone();
        let mut a_shutdown_rx = state.subscribe_shutdown();
        Some(tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = wait_watch_true(&mut a_stop_rx) => break,
                    _ = wait_watch_true(&mut a_shutdown_rx) => break,
                    res = rx.recv() => match res {
                        Ok(pkt) => {
                            if vs.audio_enabled.load(Ordering::Acquire) && st.is_share_audio_enabled() {
                                q.push((*pkt).clone());
                            }
                        }
                        Err(broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(broadcast::error::RecvError::Closed) => break,
                    }
                }
            }
        }))
    } else {
        None
    };
    if initial_audio_enabled {
        let st_audio = state.clone();
        let sid_audio = session_id.to_string();
        let _ = tokio::task::spawn_blocking(move || {
            st_audio.audio_hub.set_session_listening(&sid_audio, true);
        })
        .await;
    }

    let (term_out_tx, mut term_out_rx) = mpsc::channel::<TerminalOutbound>(128);
    let term_ctrl_tx = ctrl_tx.clone();
    let term_forward_handle = tokio::spawn(async move {
        let mut data_since_flush = 0usize;
        while let Some(item) = term_out_rx.recv().await {
            match item {
                TerminalOutbound::Data { payload } => {
                    if term_ctrl_tx
                        .send(CtrlOutboundItem::Frame {
                            channel: CHAN_TERMINAL,
                            payload,
                        })
                        .is_err()
                    {
                        break;
                    }
                    data_since_flush += 1;
                    if data_since_flush >= 16 {
                        data_since_flush = 0;
                        let (ftx, frx) = oneshot::channel();
                        if term_ctrl_tx
                            .send(CtrlOutboundItem::FlushNotify(ftx))
                            .is_err()
                            || frx.await.is_err()
                        {
                            break;
                        }
                    }
                }
                TerminalOutbound::Control(msg) => {
                    data_since_flush = 0;
                    send_control_msg(&term_ctrl_tx, &msg);
                }
            }
        }
    });
    let term_state = SessionTerminalState::new(term_out_tx, mode);
    let file_state = Arc::new(Mutex::new(SessionFileState::new()));
    let mut clipboard_image_rx = ActiveClipboardImageRx::default();
    let active_downloads: Arc<Mutex<HashMap<String, DownloadFlowState>>> =
        Arc::new(Mutex::new(HashMap::new()));

    let video_handle = if !matches!(mode, SessionMode::File | SessionMode::Terminal) {
        let vs = video_state.clone();
        let st = state.clone();
        let c_tx = ctrl_tx.clone();
        let v_tx = video_tx.clone();
        let v_stop_rx = stop_rx.clone();
        let ts = term_state.clone();
        let fs = file_state.clone();
        let dl = active_downloads.clone();
        let d_tx = display_tx.clone();
        Some(tokio::spawn(async move {
            run_video_loop(
                vs,
                st,
                c_tx,
                v_tx,
                v_stop_rx,
                initial_lock_status,
                ts,
                fs,
                dl,
                d_tx,
            )
            .await;
        }))
    } else {
        None
    };

    let lock_poll_handle = if matches!(mode, SessionMode::File | SessionMode::Terminal) {
        let vs = video_state.clone();
        let st = state.clone();
        let c_tx = ctrl_tx.clone();
        let ts = term_state.clone();
        let fs = file_state.clone();
        let dl = active_downloads.clone();
        let mut l_stop_rx = stop_rx.clone();
        let mut l_shutdown_rx = state.subscribe_shutdown();
        let can_poll_auth_dialog = mode == SessionMode::Terminal && permissions.terminal;
        Some(tokio::spawn(async move {
            let mut last_can_unlock = initial_lock_status.can_unlock;
            let mut last_requires_service = initial_lock_status.requires_service;
            let auth_dialog_tracker = Arc::new(Mutex::new(SessionAuthDialogTracker::default()));

            if can_poll_auth_dialog && !initial_lock_status.locked {
                poll_and_send_auth_dialog(AuthDialogPollReq {
                    state: &st,
                    tracker: &auth_dialog_tracker,
                    ctrl_tx: &c_tx,
                    term_state: &ts,
                    displays_override: None,
                    screen_locked: false,
                    session_eligible: true,
                })
                .await;
            }

            loop {
                if c_tx.is_closed() || *l_stop_rx.borrow() || st.is_shutting_down() {
                    break;
                }
                let poll_ms = if can_poll_auth_dialog
                    && auth_dialog_tracker
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .is_active()
                {
                    250
                } else {
                    500
                };
                tokio::select! {
                    _ = wait_watch_true(&mut l_stop_rx) => break,
                    _ = wait_watch_true(&mut l_shutdown_rx) => break,
                    _ = vs.auth_dialog_wake.notified(), if can_poll_auth_dialog => {
                        let locked = vs.screen_locked.load(Ordering::Acquire);
                        poll_and_send_auth_dialog(AuthDialogPollReq {
                            state: &st,
                            tracker: &auth_dialog_tracker,
                            ctrl_tx: &c_tx,
                            term_state: &ts,
                            displays_override: None,
                            screen_locked: locked,
                            session_eligible: true,
                        })
                        .await;
                        continue;
                    }
                    _ = tokio::time::sleep(Duration::from_millis(poll_ms)) => {}
                }
                if c_tx.is_closed() || *l_stop_rx.borrow() || st.is_shutting_down() {
                    break;
                }
                let st_poll = st.clone();
                let Ok(lock_status) = tokio::task::spawn_blocking(move || {
                    let allow_unlock = st_poll
                        .config
                        .read()
                        .unwrap_or_else(|e| e.into_inner())
                        .allow_remote_unlock;
                    st_poll.screen_lock.detect_status(allow_unlock)
                })
                .await
                else {
                    continue;
                };
                let prev_locked = vs
                    .screen_locked
                    .swap(lock_status.locked, Ordering::AcqRel);
                if lock_status.locked {
                    ts.close_all();
                    cancel_active_transfers_on_lock(&fs, &dl, &c_tx);
                }
                let policy_changed = last_can_unlock != lock_status.can_unlock
                    || last_requires_service != lock_status.requires_service;
                last_can_unlock = lock_status.can_unlock;
                last_requires_service = lock_status.requires_service;
                if prev_locked != lock_status.locked || policy_changed {
                    send_control_msg(
                        &c_tx,
                        &DirectControlMsg::ScreenLockState {
                            locked: lock_status.locked,
                            can_unlock: lock_status.can_unlock,
                            requires_service: lock_status.requires_service,
                            remaining_attempts: Some(
                                st.screen_lock.remaining_attempts(&vs.peer_ip),
                            ),
                        },
                    );
                }
                if can_poll_auth_dialog {
                    poll_and_send_auth_dialog(AuthDialogPollReq {
                        state: &st,
                        tracker: &auth_dialog_tracker,
                        ctrl_tx: &c_tx,
                        term_state: &ts,
                        displays_override: None,
                        screen_locked: lock_status.locked,
                        session_eligible: true,
                    })
                    .await;
                }
            }
        }))
    } else {
        None
    };

    let mut control_tasks: JoinSet<()> = JoinSet::new();
    let mut shutdown_rx = state.subscribe_shutdown();

    let mut last_rx_at = Instant::now();
    let mut heartbeat_tick = tokio::time::interval_at(
        tokio::time::Instant::now() + Duration::from_secs(5),
        Duration::from_secs(5),
    );
    heartbeat_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    let mut end_kind = SessionEndKind::Drop;

    loop {
        if *kick_rx.borrow() || *writer_done_rx.borrow() || state.is_shutting_down() {
            break;
        }
        let next_msg = tokio::select! {
            _ = wait_watch_true(&mut shutdown_rx) => break,
            _ = wait_watch_true(kick_rx) => break,
            _ = wait_watch_true(writer_done_rx) => break,
            Some(_) = control_tasks.join_next(), if !control_tasks.is_empty() => continue,
            _ = heartbeat_tick.tick() => {
                if last_rx_at.elapsed() > Duration::from_secs(20) {
                    break;
                }
                let _ = ctrl_tx.send(CtrlOutboundItem::WsPing);
                continue;
            }
            Ok(()) = quality_rx.changed() => {
                let next_quality = quality_rx.borrow_and_update().clone();
                if !video_state.user_overrode_quality.load(Ordering::Acquire) {
                    *video_state
                        .quality
                        .write()
                        .unwrap_or_else(|e| e.into_inner()) = next_quality;
                    video_state
                        .abr
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .reset();
                    video_state.force_refresh.store(true, Ordering::Release);
                    video_state.wake_notify.notify_waiters();
                }
                continue;
            }
            Ok(()) = share_audio_rx.changed() => {
                let share_now = *share_audio_rx.borrow_and_update();
                let base_audio_perm = !matches!(mode, SessionMode::File | SessionMode::Terminal)
                    && permissions.audio;
                let mut eff_perms = permissions;
                eff_perms.audio = base_audio_perm && share_now;
                let effective_audio = share_now
                    && base_audio_perm
                    && video_state.user_wants_audio.load(Ordering::Acquire);
                let prev_audio = video_state
                    .audio_enabled
                    .swap(effective_audio, Ordering::AcqRel);
                if prev_audio != effective_audio {
                    state.diag_log.log_event(
                        "audio_state",
                        &format!(
                            "sid={session_id} active={effective_audio} reason=host_setting"
                        ),
                    );
                }
                let st_audio = state.clone();
                let vs_audio = video_state.clone();
                let sid_audio = session_id.to_string();
                let stop_rx_audio = stop_rx.clone();
                control_tasks.spawn(async move {
                    let _ = tokio::task::spawn_blocking(move || {
                        if *stop_rx_audio.borrow() || st_audio.is_shutting_down() {
                            return;
                        }
                        let desired = vs_audio.audio_enabled.load(Ordering::Acquire)
                            && st_audio.is_share_audio_enabled();
                        st_audio.audio_hub.set_session_listening(&sid_audio, desired);
                        if desired && (*stop_rx_audio.borrow() || st_audio.is_shutting_down()) {
                            st_audio.audio_hub.set_session_listening(&sid_audio, false);
                        }
                    })
                    .await;
                });
                let displays_snap = video_state
                    .last_announced_displays
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                let active_id = video_state
                    .active_display_id
                    .read()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                let q = video_state
                    .quality
                    .read()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                let host_info = build_host_info_payload_async(
                    state,
                    displays_snap,
                    active_id,
                    eff_perms,
                    q,
                    None,
                    effective_audio,
                )
                .await;
                send_control_msg(ctrl_tx, &DirectControlMsg::HostInfo(host_info));
                continue;
            }
            item = ws_stream.next() => {
                match item {
                    Some(Ok(m)) => m,
                    _ => break,
                }
            }
        };

        last_rx_at = Instant::now();

        let raw = match next_msg {
            Message::Binary(b) => b,
            Message::Ping(_) => {
                // Flush tungstenite's auto-queued Pong promptly even on idle File/View sessions.
                let (ftx, _frx) = oneshot::channel();
                let _ = ctrl_tx.send(CtrlOutboundItem::FlushNotify(ftx));
                continue;
            }
            Message::Pong(_) => continue,
            Message::Close(_) => break,
            _ => break, // Plaintext frames post-hello violate protocol -> close immediately!
        };

        let Ok((channel, payload)) = rx_cipher.open(&raw) else {
            // AEAD authentication or strict monotonic sequence failure -> close immediately!
            break;
        };

        match channel {
            CHAN_CONTROL => {
                let ctrl = match decode_json_slice::<DirectControlMsg>(&payload) {
                    Ok(ctrl) => ctrl,
                    Err(err) => {
                        eprintln!("[iwr-host] ignoring undecodable control message in session {session_id}: {err}");
                        continue;
                    }
                };
                if !handle_session_control(
                    session_id,
                    mode,
                    permissions,
                    ctrl,
                    &video_state,
                    &file_state,
                    &term_state,
                    &mut clipboard_image_rx,
                    &active_downloads,
                    ctrl_tx,
                    bulk_tx,
                    &workbench_tx,
                    &display_tx,
                    &mut control_tasks,
                    &stop_rx,
                    state,
                ) {
                    end_kind = SessionEndKind::Explicit;
                    break;
                }
            }
            CHAN_INPUT => {
                if mode == SessionMode::Control && permissions.control {
                    if let Ok(evt) = decode_json_slice::<InputEvent>(&payload) {
                        let now_ms = now_epoch_ms();
                        let locked = video_state.screen_locked.load(Ordering::Acquire);
                        let recent_capture_err = {
                            let err_ms = video_state.last_capture_err_ms.load(Ordering::Acquire);
                            err_ms != 0 && now_ms.saturating_sub(err_ms) <= 5_000
                        };
                        if (locked || recent_capture_err)
                            && matches!(
                                evt,
                                InputEvent::MouseMove { .. }
                                    | InputEvent::MouseRel { .. }
                                    | InputEvent::MouseDown { .. }
                                    | InputEvent::Wheel { .. }
                                    | InputEvent::KeyDown { .. }
                                    | InputEvent::TypeText { .. }
                                    | InputEvent::Pen { .. }
                            )
                        {
                            let prev_ms = video_state.last_input_wake_ms.load(Ordering::Acquire);
                            if now_ms.saturating_sub(prev_ms) >= 1_500
                                && video_state
                                    .last_input_wake_ms
                                    .compare_exchange(
                                        prev_ms,
                                        now_ms,
                                        Ordering::AcqRel,
                                        Ordering::Acquire,
                                    )
                                    .is_ok()
                            {
                                let st_wake = state.clone();
                                tokio::task::spawn_blocking(move || {
                                    st_wake.wake_display();
                                });
                            }
                        }
                        let active_id = video_state
                            .active_display_id
                            .read()
                            .unwrap_or_else(|e| e.into_inner())
                            .clone();
                        let (active_bounds, virtual_bounds, clamp_bounds) =
                            state.resolve_input_bounds_with_clamp(&active_id);

                        state.remote_input.note_remote_input();
                        state.input_dispatcher.inject_with_clamp(
                            session_id,
                            active_bounds,
                            virtual_bounds,
                            clamp_bounds,
                            &evt,
                        );

                        let tap_probe_coords = if video_state.can_control {
                            let mut ptr_state = video_state
                                .text_focus_pointer
                                .lock()
                                .unwrap_or_else(|e| e.into_inner());
                            match &evt {
                                InputEvent::MouseMove { x, y }
                                    if x.is_finite() && y.is_finite() =>
                                {
                                    ptr_state.pointer_norm =
                                        (x.clamp(0.0, 1.0), y.clamp(0.0, 1.0));
                                    None
                                }
                                InputEvent::MouseRel { dx, dy }
                                    if dx.is_finite() && dy.is_finite() =>
                                {
                                    let w = f64::from(active_bounds.width.max(1));
                                    let h = f64::from(active_bounds.height.max(1));
                                    ptr_state.pointer_norm = (
                                        (ptr_state.pointer_norm.0 + dx / w).clamp(0.0, 1.0),
                                        (ptr_state.pointer_norm.1 + dy / h).clamp(0.0, 1.0),
                                    );
                                    None
                                }
                                InputEvent::MouseDown { b: 0 } => {
                                    ptr_state.last_left_down_at_ms = Some(now_ms);
                                    ptr_state.last_left_down_norm = Some(ptr_state.pointer_norm);
                                    None
                                }
                                InputEvent::MouseUp { b: 0 } => {
                                    let down_at = ptr_state.last_left_down_at_ms.take();
                                    let down_norm = ptr_state.last_left_down_norm.take();
                                    let up_norm = ptr_state.pointer_norm;
                                    if video_state.text_focus_enabled.load(Ordering::Acquire)
                                        && crate::text_focus::is_tap_like_click(
                                            down_at, down_norm, now_ms, up_norm,
                                        )
                                    {
                                        Some(up_norm)
                                    } else {
                                        None
                                    }
                                }
                                InputEvent::Pen {
                                    phase,
                                    x,
                                    y,
                                    barrel,
                                    ..
                                } if x.is_finite() && y.is_finite() => {
                                    let norm = (x.clamp(0.0, 1.0), y.clamp(0.0, 1.0));
                                    ptr_state.pointer_norm = norm;
                                    match phase {
                                        PenPhase::Down if !barrel => {
                                            ptr_state.last_left_down_at_ms = Some(now_ms);
                                            ptr_state.last_left_down_norm = Some(norm);
                                            None
                                        }
                                        PenPhase::Up if !barrel => {
                                            let down_at = ptr_state.last_left_down_at_ms.take();
                                            let down_norm = ptr_state.last_left_down_norm.take();
                                            if video_state
                                                .text_focus_enabled
                                                .load(Ordering::Acquire)
                                                && crate::text_focus::is_tap_like_click(
                                                    down_at, down_norm, now_ms, norm,
                                                )
                                            {
                                                Some(norm)
                                            } else {
                                                None
                                            }
                                        }
                                        PenPhase::Cancel => {
                                            ptr_state.last_left_down_at_ms = None;
                                            ptr_state.last_left_down_norm = None;
                                            None
                                        }
                                        _ => None,
                                    }
                                }
                                InputEvent::Reset => {
                                    ptr_state.last_left_down_at_ms = None;
                                    ptr_state.last_left_down_norm = None;
                                    None
                                }
                                _ => None,
                            }
                        } else {
                            None
                        };

                        if let Some((click_norm_x, click_norm_y)) = tap_probe_coords {
                            while control_tasks.try_join_next().is_some() {}
                            let gen = video_state.text_focus_gen.fetch_add(1, Ordering::AcqRel) + 1;
                            let vs_probe = video_state.clone();
                            let st_probe = state.clone();
                            let ctrl_tx_probe = ctrl_tx.clone();
                            let stop_rx_probe = stop_rx.clone();
                            control_tasks.spawn(async move {
                                run_text_focus_probe_task(
                                    gen,
                                    click_norm_x,
                                    click_norm_y,
                                    vs_probe,
                                    st_probe,
                                    ctrl_tx_probe,
                                    stop_rx_probe,
                                )
                                .await;
                            });
                        }
                    }
                }
            }
            CHAN_FILE if permissions.files => {
                if video_state.screen_locked.load(Ordering::Acquire) {
                    continue;
                }
                match FileChunkHeader::decode(&payload) {
                    Ok((hdr, bytes)) => {
                        let res = file_state
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .write_chunk(&hdr.id, hdr.offset, bytes);
                        if let Err(reason) = res {
                            send_control_msg(
                                ctrl_tx,
                                &DirectControlMsg::FileCancel { id: hdr.id, reason },
                            );
                        }
                    }
                    Err(err) => {
                        eprintln!("[iwr-host] dropping undecodable file chunk in session {session_id}: {err}");
                    }
                }
            }
            CHAN_TERMINAL
                if permissions.terminal
                    && matches!(mode, SessionMode::Terminal | SessionMode::Control) =>
            {
                if video_state.screen_locked.load(Ordering::Acquire) {
                    term_state.close_all();
                    continue;
                }
                match TerminalDataHeader::decode(&payload) {
                    Ok((hdr, bytes)) => {
                        term_state.write_input(&hdr.id, bytes);
                        if bytes.contains(&b'\r') || bytes.contains(&b'\n') {
                            video_state.auth_dialog_wake.notify_one();
                        }
                    }
                    Err(err) => {
                        eprintln!("[iwr-host] dropping undecodable terminal chunk in session {session_id}: {err}");
                    }
                }
            }
            CHAN_CLIPBOARD_IMAGE => match ClipboardImageChunkHeader::decode(&payload) {
                Ok((hdr, slice)) => {
                    if video_state.screen_locked.load(Ordering::Acquire) {
                        clipboard_image_rx.remove(&hdr.id);
                        continue;
                    }
                    if !permissions.clipboard || !state.is_clipboard_sync_enabled() {
                        clipboard_image_rx.remove(&hdr.id);
                        send_control_msg(
                            ctrl_tx,
                            &DirectControlMsg::ClipboardImageResult {
                                id: hdr.id,
                                ok: false,
                                error: Some("clipboard_disabled".to_string()),
                            },
                        );
                    } else {
                        match clipboard_image_rx.push_chunk(hdr, slice) {
                            Ok(Some(completed)) => {
                                let st_clip = state.clone();
                                let st_bcast = state.clone();
                                let exclude_sid = session_id.to_string();
                                let vs_clip = video_state.clone();
                                let ts_clip = term_state.clone();
                                let reply_tx = ctrl_tx.clone();
                                control_tasks.spawn(async move {
                                    let id = completed.id;
                                    let bytes = completed.bytes;
                                    let mime = completed.mime;
                                    let res = tokio::task::spawn_blocking(move || {
                                        if check_live_screen_lock(&st_clip, &vs_clip, &ts_clip)
                                            .locked
                                        {
                                            return Err("Host OS is locked.".to_string());
                                        }
                                        let dims = st_clip
                                            .clipboard
                                            .write_image_from_controller(&bytes, mime)?;
                                        let stored_png = st_clip.clipboard.read_image_png();
                                        Ok((dims, stored_png))
                                    })
                                    .await;
                                    let reply = match res {
                                        Ok(Ok((_dims, stored_png))) => {
                                            if let Some(png) = stored_png {
                                                st_bcast.broadcast_clipboard_image(
                                                    &png,
                                                    Some(&exclude_sid),
                                                );
                                            }
                                            DirectControlMsg::ClipboardImageResult {
                                                id,
                                                ok: true,
                                                error: None,
                                            }
                                        }
                                        Ok(Err(err)) => DirectControlMsg::ClipboardImageResult {
                                            id,
                                            ok: false,
                                            error: Some(err),
                                        },
                                        Err(err) => DirectControlMsg::ClipboardImageResult {
                                            id,
                                            ok: false,
                                            error: Some(format!(
                                                "clipboard image task failed: {err}"
                                            )),
                                        },
                                    };
                                    send_control_msg(&reply_tx, &reply);
                                });
                            }
                            Ok(None) => {}
                            Err((id, reason)) => {
                                send_control_msg(
                                    ctrl_tx,
                                    &DirectControlMsg::ClipboardImageResult {
                                        id,
                                        ok: false,
                                        error: Some(reason.to_string()),
                                    },
                                );
                            }
                        }
                    }
                }
                Err(err) => {
                    eprintln!(
                        "[iwr-host] dropping undecodable clipboard image chunk in session {session_id}: {err}"
                    );
                }
            },
            _ => {}
        }
    }

    let was_audio_active = video_state.audio_enabled.swap(false, Ordering::AcqRel);
    if was_audio_active {
        state.diag_log.log_event(
            "audio_state",
            &format!("sid={session_id} active=false reason=disconnect"),
        );
    }
    state.diag_log.log_event(
        "session_disconnect",
        &format!(
            "sid={session_id} reason={} duration_ms={}",
            if end_kind == SessionEndKind::Explicit {
                "explicit"
            } else {
                "drop"
            },
            video_state.session_started_at.elapsed().as_millis()
        ),
    );
    let _ = stop_tx.send(true);
    {
        let mut dl_guard = active_downloads.lock().unwrap_or_else(|e| e.into_inner());
        for (_, flow) in dl_guard.drain() {
            flow.cancelled.store(true, Ordering::Release);
            flow.ack_notify.notify_waiters();
        }
    }
    file_state.lock().unwrap_or_else(|e| e.into_inner()).abort_all();
    term_state.shutdown_all();
    drop(control_tasks);
    display_handle.abort();
    term_forward_handle.abort();
    workbench_handle.abort();
    if let Some(ah) = audio_forward_handle {
        ah.abort();
    }
    if let Some(vh) = video_handle {
        vh.abort();
    }
    if let Some(lh) = lock_poll_handle {
        lh.abort();
    }
    end_kind
}

enum WorkbenchTask {
    List {
        req_id: String,
        active_id: String,
    },
    Action {
        window_id: String,
        action: iwr_protocol::WindowWorkbenchAction,
        active_id: String,
    },
}

enum DisplayTask {
    SelectDisplay {
        display_id: String,
    },
    SyncSnugObservation,
    ReconcileViewport,
    VirtualDisplay {
        action: VirtualDisplayAction,
        width: Option<u32>,
        height: Option<u32>,
        scale_factor: Option<f64>,
        preset: Option<VirtualDisplayPreset>,
        clarity: Option<VirtualDisplayClarity>,
    },
}

fn viewport_to_physical(vp: &ClientViewport) -> (u32, u32, f64) {
    let scale = if vp.scale_factor.is_finite() && vp.scale_factor > 0.25 {
        vp.scale_factor.clamp(1.0, 4.0)
    } else {
        1.0
    };
    let pw = ((f64::from(vp.width) * scale).round() as u32).max(vp.width);
    let ph = ((f64::from(vp.height) * scale).round() as u32).max(vp.height);
    (pw, ph, scale)
}

struct SnugReconcileContext<'a> {
    displays: &'a [DisplayInfo],
    current_active: &'a str,
    can_control: bool,
    user_selected: bool,
    wants_virtual_display: bool,
    snug_switched: bool,
    allow_initial_attach: bool,
    viewport: Option<&'a ClientViewport>,
    defer_unsettled_snug: bool,
}

fn resolve_snug_reconcile_target(ctx: &SnugReconcileContext<'_>) -> Option<String> {
    let configured = if ctx.defer_unsettled_snug {
        load_snug_configured_screens()
    } else {
        Vec::new()
    };
    resolve_snug_reconcile_target_with_config(ctx, &configured)
}

fn resolve_snug_reconcile_target_with_config(
    ctx: &SnugReconcileContext<'_>,
    configured: &[SnugConfiguredScreen],
) -> Option<String> {
    if !ctx.can_control || ctx.user_selected || !ctx.wants_virtual_display {
        return None;
    }
    let active_entry = ctx.displays.iter().find(|d| d.id == ctx.current_active);
    let (vp_phys_w, vp_phys_h, vp_scale) =
        ctx.viewport.map(viewport_to_physical).unwrap_or((0, 0, 1.0));
    let best_id = pick_best_snug_display(ctx.displays, vp_phys_w, vp_phys_h, vp_scale)?;
    let best_disp = ctx.displays.iter().find(|d| d.id == best_id)?;

    if let Some(active_disp) = active_entry.filter(|d| is_snug_display(d)) {
        if ctx.viewport.is_some()
            && best_disp.id != active_disp.id
            && score_snug_display_match(best_disp, vp_phys_w, vp_phys_h, vp_scale) + 1.5
                < score_snug_display_match(active_disp, vp_phys_w, vp_phys_h, vp_scale)
        {
            return Some(best_disp.id.clone());
        }
        return None;
    }

    if !ctx.snug_switched && ctx.allow_initial_attach {
        if ctx.defer_unsettled_snug
            && !active_entry.is_some_and(is_snug_display)
            && is_snug_display(best_disp)
        {
            if !is_snug_display_mode_settled(best_disp, configured) {
                return None;
            }
            if ctx.viewport.is_some()
                && !is_snug_class_compatible(best_disp, vp_phys_w, vp_phys_h, vp_scale)
                && snug_config_expects_compatible_display(
                    configured,
                    vp_phys_w,
                    vp_phys_h,
                    vp_scale,
                )
            {
                return None;
            }
        }
        return Some(best_disp.id.clone());
    }
    None
}

fn teardown_session_virtual_display_and_restore_windows(
    st: &SharedHostState,
    sid: &str,
    preferred_physical_id: Option<&str>,
) -> Vec<DisplayInfo> {
    let pre_displays = st.refresh_displays_blocking();
    if !st.any_other_session_on_virtual_display(sid, &pre_displays) {
        st.window_restore
            .evacuate_and_restore_before_teardown(&pre_displays, preferred_physical_id);
    }
    st.virtual_display.remove_for_session(sid);
    let mut displays = st.refresh_displays_blocking();
    if !st.any_other_session_on_virtual_display(sid, &displays) {
        if !st.fake_capture && cfg!(target_os = "macos") && request_snug_graceful_teardown() {
            for _ in 0..16 {
                if !displays.iter().any(is_snug_display) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
                displays = st.refresh_displays_blocking();
            }
        }
        st.window_restore
            .restore_and_clear_to(&displays, preferred_physical_id);
    }
    st.sync_macos_dock_autohide();
    st.sync_windows_virtual_taskbar();
    displays
}

fn should_defer_windows_vd_ensure_while_locked(
    defer_windows_vd_on_lock: bool,
    screen_locked: bool,
) -> bool {
    screen_locked && defer_windows_vd_on_lock
}

fn format_virtual_display_error_notice(
    err: &VirtualDisplayError,
    is_macos: bool,
    is_windows: bool,
    snug_installed: bool,
) -> (NoticeLevel, &'static str, String) {
    match err {
        VirtualDisplayError::ScreenLocked => (
            NoticeLevel::Info,
            "virtual_display_deferred_locked",
            "请先解锁电脑，解锁后将自动切换至虚拟屏".to_string(),
        ),
        VirtualDisplayError::DriverNotInstalled => {
            let text = if is_macos {
                if snug_installed {
                    "Snug 已运行但未检测到启用的虚拟屏，请在 Mac 菜单栏 Snug 图标中开启手机屏或平板屏"
                        .to_string()
                } else {
                    "未检测到开源 Snug 虚拟屏应用，请先在 Mac 安装并运行 Snug.app（github.com/zephyr4123/snug）"
                        .to_string()
                }
            } else if is_windows {
                "被控电脑尚未安装虚拟屏驱动（Parsec VDD / Virtual-Display-Driver），已自动回退至实体屏幕。可在被控电脑端首页打开「虚拟屏配置引导」完成安装。"
                    .to_string()
            } else {
                "当前被控主机未启用虚拟显示器，已自动回退至实体屏幕。".to_string()
            };
            (NoticeLevel::Warn, "virtual_display_unavailable", text)
        }
        VirtualDisplayError::DriverHandleStale { win32_error } => {
            let code_suffix = win32_error
                .map(|c| format!("（错误码 {c}）"))
                .unwrap_or_default();
            (
                NoticeLevel::Warn,
                "virtual_display_driver_error",
                format!(
                    "虚拟屏驱动已安装，但设备通信句柄失效{code_suffix}，已回退至实体屏幕。请重试或在被控端重新启用虚拟屏驱动。"
                ),
            )
        }
        VirtualDisplayError::ActivationTimeout { driver } => {
            let driver_label = match driver {
                VirtualDisplayDriver::Vdd => "Parsec VDD",
                VirtualDisplayDriver::MttVdd => "Virtual Display Driver (HDR)",
                VirtualDisplayDriver::Cgvirtual => "CGVirtualDisplay",
                VirtualDisplayDriver::Xrandr => "xrandr",
                VirtualDisplayDriver::Companion => "外接虚拟副屏",
                VirtualDisplayDriver::Simulated => "内置模拟驱动",
                VirtualDisplayDriver::None => "虚拟屏驱动",
            };
            (
                NoticeLevel::Warn,
                "virtual_display_activation_timeout",
                format!(
                    "虚拟屏驱动（{driver_label}）已安装，但系统未在超时内激活扩展屏幕，已回退至实体屏幕。请确认 Windows 显示模式为「扩展这些显示器」后重试。"
                ),
            )
        }
        VirtualDisplayError::PipePermissionOrBusy { win32_error } => {
            let code_suffix = win32_error
                .map(|c| format!("（错误码 {c}）"))
                .unwrap_or_default();
            (
                NoticeLevel::Warn,
                "virtual_display_pipe_error",
                format!(
                    "虚拟屏驱动控制管道访问失败或繁忙{code_suffix}，已回退至实体屏幕。请检查虚拟屏驱动服务权限或稍后重试。"
                ),
            )
        }
        VirtualDisplayError::MaxDisplaysReached => (
            NoticeLevel::Warn,
            "virtual_display_limit_reached",
            "虚拟屏数量已达上限，无法创建更多虚拟屏，已保持当前显示设置。".to_string(),
        ),
        VirtualDisplayError::ResizeFailed { win32_error } => {
            let code_suffix = win32_error
                .map(|c| format!("（错误码 {c}）"))
                .unwrap_or_default();
            (
                NoticeLevel::Warn,
                "virtual_display_resize_failed",
                format!("虚拟屏分辨率调整失败{code_suffix}，已保持当前显示设置。"),
            )
        }
        VirtualDisplayError::BackendUnavailable { .. } => (
            NoticeLevel::Warn,
            "virtual_display_backend_error",
            "当前主机虚拟屏后端暂不可用，已回退至实体屏幕。".to_string(),
        ),
    }
}

async fn execute_display_task(
    session_id: &str,
    task: DisplayTask,
    video_state: &Arc<SessionVideoState>,
    out_tx: &mpsc::UnboundedSender<CtrlOutboundItem>,
    state: &Arc<SharedHostState>,
    session_stop_rx: &watch::Receiver<bool>,
) {
    if *session_stop_rx.borrow() || state.is_shutting_down() {
        return;
    }
    match task {
        DisplayTask::SyncSnugObservation => {
            let st = state.clone();
            let _ = tokio::task::spawn_blocking(move || st.sync_snug_observation()).await;
        }
        DisplayTask::ReconcileViewport => {
            if !video_state.can_control
                || video_state.user_selected_display.load(Ordering::Acquire)
                || !video_state.wants_virtual_display.load(Ordering::Acquire)
                || video_state.screen_locked.load(Ordering::Acquire)
            {
                let st = state.clone();
                if let Err(err) =
                    tokio::task::spawn_blocking(move || st.sync_snug_observation()).await
                {
                    eprintln!("[iwr-host] sync_snug_observation failed: {err}");
                }
                return;
            }
            let viewport_snap = video_state
                .controller_viewport
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            let epoch_before = video_state
                .display_reconcile_epoch
                .load(Ordering::Acquire);
            let st = state.clone();
            let displays = tokio::task::spawn_blocking(move || st.refresh_displays_blocking())
                .await
                .unwrap_or_else(|_| state.cached_displays());

            if video_state
                .display_reconcile_epoch
                .load(Ordering::Acquire)
                != epoch_before
                || video_state.user_selected_display.load(Ordering::Acquire)
                || video_state.screen_locked.load(Ordering::Acquire)
            {
                let st_sync = state.clone();
                let _ = tokio::task::spawn_blocking(move || st_sync.sync_snug_observation()).await;
                return;
            }

            let current_active = video_state
                .active_display_id
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            let snug_switched = video_state.snug_switched.load(Ordering::Acquire);
            let snug_now =
                detect_snug_companion_with_override(&displays, state.fake_snug_companion);
            let allow_initial_attach =
                snug_now || video_state.session_started_at.elapsed() <= Duration::from_secs(10);

            let Some(next_id) = resolve_snug_reconcile_target(&SnugReconcileContext {
                displays: &displays,
                current_active: &current_active,
                can_control: video_state.can_control,
                user_selected: false,
                wants_virtual_display: video_state.wants_virtual_display.load(Ordering::Acquire),
                snug_switched,
                allow_initial_attach,
                viewport: viewport_snap.as_ref(),
                defer_unsettled_snug: !state.fake_capture
                    && video_state.session_started_at.elapsed() < Duration::from_millis(3500),
            }) else {
                // If a Windows/VDD virtual display request was deferred while the host was locked
                // (or the session prefers a virtual display on Windows after unlock), create and
                // switch to it now automatically.
                let deferred_spec = state.take_deferred_virtual_display(session_id).or_else(|| {
                    let windows_auto = cfg!(windows)
                        && !state.fake_capture
                        && !video_state.active_is_virtual.load(Ordering::Acquire)
                        && !state.virtual_display.has_session(session_id)
                        && state.virtual_display.is_supported();
                    if windows_auto {
                        Some(DeferredVirtualDisplaySpec {
                            width: viewport_snap.as_ref().map(|v| v.width),
                            height: viewport_snap.as_ref().map(|v| v.height),
                            scale_factor: viewport_snap.as_ref().map(|v| v.scale_factor),
                            preset: Some(VirtualDisplayPreset::Auto),
                            clarity: None,
                        })
                    } else {
                        None
                    }
                });
                if let Some(spec) = deferred_spec {
                    let st_vd = state.clone();
                    let sid_vd = session_id.to_string();
                    let stop_vd = session_stop_rx.clone();
                    let created = tokio::task::spawn_blocking(move || {
                        if *stop_vd.borrow() || st_vd.is_shutting_down() {
                            return None;
                        }
                        let pre = st_vd.refresh_displays_blocking();
                        st_vd.window_restore.observe_physical_windows(&pre);
                        let res = st_vd.virtual_display.ensure_for_session_with_clarity_result(
                            &sid_vd,
                            spec.preset,
                            spec.clarity,
                            spec.width,
                            spec.height,
                            spec.scale_factor,
                        );
                        if *stop_vd.borrow() || st_vd.is_shutting_down() {
                            if res.is_ok() {
                                st_vd.virtual_display.remove_for_session(&sid_vd);
                            }
                            return None;
                        }
                        let fresh = st_vd.refresh_displays_blocking();
                        Some((res, fresh))
                    })
                    .await
                    .ok()
                    .flatten();

                    if let Some((res, fresh_displays)) = created {
                        match res {
                            Ok(chosen) => {
                                if video_state.screen_locked.load(Ordering::Acquire) {
                                    // Re-locked mid-creation: tear down immediately so no slot leaks
                                    // and keep the deferred request for the next unlock.
                                    let st_rm = state.clone();
                                    let sid_rm = session_id.to_string();
                                    let _ = tokio::task::spawn_blocking(move || {
                                        st_rm.virtual_display.remove_for_session(&sid_rm);
                                    })
                                    .await;
                                    state.set_deferred_virtual_display(session_id, spec);
                                    return;
                                }
                                let next_id = chosen.id.clone();
                                let commit_epoch = {
                                    let _commit_guard = video_state
                                        .display_commit_lock
                                        .lock()
                                        .unwrap_or_else(|e| e.into_inner());
                                    if video_state
                                        .display_reconcile_epoch
                                        .load(Ordering::Acquire)
                                        != epoch_before
                                        || video_state.user_selected_display.load(Ordering::Acquire)
                                        || video_state.screen_locked.load(Ordering::Acquire)
                                    {
                                        None
                                    } else {
                                        video_state.active_is_virtual.store(true, Ordering::Release);
                                        *video_state
                                            .active_display_id
                                            .write()
                                            .unwrap_or_else(|e| e.into_inner()) = next_id.clone();
                                        *video_state
                                            .last_announced_displays
                                            .lock()
                                            .unwrap_or_else(|e| e.into_inner()) =
                                            fresh_displays.clone();
                                        let next_epoch = video_state
                                            .display_reconcile_epoch
                                            .fetch_add(1, Ordering::AcqRel)
                                            + 1;
                                        state.set_session_active_display(
                                            session_id,
                                            next_id.clone(),
                                        );
                                        Some(next_epoch)
                                    }
                                };
                                let st_sync = state.clone();
                                let _ = tokio::task::spawn_blocking(move || {
                                    st_sync.sync_snug_observation()
                                })
                                .await;
                                if let Some(ce) = commit_epoch {
                                    let _commit_guard = video_state
                                        .display_commit_lock
                                        .lock()
                                        .unwrap_or_else(|e| e.into_inner());
                                    if video_state
                                        .display_reconcile_epoch
                                        .load(Ordering::Acquire)
                                        == ce
                                    {
                                        video_state.force_refresh.store(true, Ordering::Release);
                                        video_state.wake_notify.notify_waiters();
                                        state.emit_event(HostRuntimeEvent::VirtualDisplayChanged {
                                            status: state.virtual_display_status(),
                                        });
                                        send_control_msg(
                                            out_tx,
                                            &DirectControlMsg::DisplayChanged {
                                                displays: state
                                                    .advertised_displays(&fresh_displays),
                                                active_display_id: next_id,
                                            },
                                        );
                                    }
                                }
                                state.window_restore.schedule_compositor_heal();
                                return;
                            }
                            Err(err) => {
                                state.diag_log.log_event(
                                    "virtual_display_error",
                                    &format!(
                                        "sid={session_id} action=reconcile_after_unlock stage={} win32_error={:?}",
                                        err.stage(),
                                        err.win32_error()
                                    ),
                                );
                                video_state
                                    .wants_virtual_display
                                    .store(false, Ordering::Release);
                                state.set_session_wants_virtual_display(session_id, false);
                                let (level, code, text) = format_virtual_display_error_notice(
                                    &err,
                                    cfg!(target_os = "macos"),
                                    cfg!(windows),
                                    is_snug_installed(),
                                );
                                send_control_msg(
                                    out_tx,
                                    &DirectControlMsg::Notice {
                                        level,
                                        code: code.to_string(),
                                        text,
                                    },
                                );
                                return;
                            }
                        }
                    }
                }
                let st_sync = state.clone();
                let _ = tokio::task::spawn_blocking(move || st_sync.sync_snug_observation()).await;
                return;
            };

            if next_id == current_active {
                let st_sync = state.clone();
                let _ = tokio::task::spawn_blocking(move || st_sync.sync_snug_observation()).await;
                return;
            }
            let was_virtual = video_state.active_is_virtual.load(Ordering::Acquire)
                || displays.iter().any(|d| {
                    d.id == current_active && (d.is_virtual == Some(true) || is_snug_display(d))
                });
            if !was_virtual {
                let st_obs = state.clone();
                let displays_obs = displays.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    st_obs.window_restore.observe_physical_windows(&displays_obs);
                })
                .await;
                if video_state
                    .display_reconcile_epoch
                    .load(Ordering::Acquire)
                    != epoch_before
                    || video_state.user_selected_display.load(Ordering::Acquire)
                    || video_state.screen_locked.load(Ordering::Acquire)
                {
                    let st_sync = state.clone();
                    let _ = tokio::task::spawn_blocking(move || st_sync.sync_snug_observation()).await;
                    return;
                }
            }
            let next_is_virtual = displays.iter().any(|d| {
                d.id == next_id && (d.is_virtual == Some(true) || is_snug_display(d))
            });
            let Some(commit_epoch) = ({
                let _commit_guard = video_state
                    .display_commit_lock
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                if video_state
                    .display_reconcile_epoch
                    .load(Ordering::Acquire)
                    != epoch_before
                    || video_state.user_selected_display.load(Ordering::Acquire)
                    || video_state.screen_locked.load(Ordering::Acquire)
                {
                    None
                } else {
                    video_state.snug_switched.store(true, Ordering::Release);
                    video_state
                        .active_is_virtual
                        .store(next_is_virtual, Ordering::Release);
                    *video_state
                        .active_display_id
                        .write()
                        .unwrap_or_else(|e| e.into_inner()) = next_id.clone();
                    *video_state
                        .last_announced_displays
                        .lock()
                        .unwrap_or_else(|e| e.into_inner()) = displays.clone();
                    let next_epoch = video_state
                        .display_reconcile_epoch
                        .fetch_add(1, Ordering::AcqRel)
                        + 1;
                    state.set_session_active_display(session_id, next_id.clone());
                    Some(next_epoch)
                }
            }) else {
                let st_sync = state.clone();
                let _ = tokio::task::spawn_blocking(move || st_sync.sync_snug_observation()).await;
                return;
            };
            let st_sync = state.clone();
            let _ = tokio::task::spawn_blocking(move || st_sync.sync_snug_observation()).await;
            {
                let _commit_guard = video_state
                    .display_commit_lock
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                if video_state.display_reconcile_epoch.load(Ordering::Acquire) == commit_epoch {
                    video_state.force_refresh.store(true, Ordering::Release);
                    video_state.wake_notify.notify_waiters();
                    send_control_msg(
                        out_tx,
                        &DirectControlMsg::DisplayChanged {
                            displays: state.advertised_displays(&displays),
                            active_display_id: next_id,
                        },
                    );
                }
            }
            state.window_restore.schedule_compositor_heal();
        }
        DisplayTask::SelectDisplay { display_id } => {
            state.clear_deferred_virtual_display(session_id);
            video_state
                .display_reconcile_epoch
                .fetch_add(1, Ordering::AcqRel);
            let prev_active_id = video_state
                .active_display_id
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            let prev_was_virtual = video_state.active_is_virtual.load(Ordering::Acquire);
            let can_control = video_state.can_control;
            let st = state.clone();
            let sid = session_id.to_string();
            let outcome = tokio::task::spawn_blocking(move || {
                let displays = st.refresh_displays_blocking();
                let resolved = if display_id == "primary" {
                    select_primary_display_id(&displays)
                } else if displays.iter().any(|d| d.id == display_id) {
                    display_id
                } else {
                    return None;
                };
                let was_virtual = prev_was_virtual
                    || st.virtual_display.has_session(&sid)
                    || displays
                        .iter()
                        .find(|d| d.id == prev_active_id)
                        .is_some_and(|d| d.is_virtual == Some(true) || is_snug_display(d));
                let target_disp = displays.iter().find(|d| d.id == resolved);
                let target_is_virtual =
                    target_disp.is_some_and(|d| d.is_virtual == Some(true) || is_snug_display(d));
                let target_is_snug = target_disp.is_some_and(is_snug_display);

                let mut next_snug_switched = None;
                let mut should_restore_physical = false;
                if can_control {
                    if !was_virtual && target_is_virtual {
                        st.window_restore.observe_physical_windows(&displays);
                        if target_is_snug {
                            next_snug_switched = Some(true);
                        }
                    } else if was_virtual && !target_is_virtual {
                        // Keep virtual/Snug display online for instant left-right switching;
                        // only evacuate/restore windows onto the physical display without wiping baseline.
                        next_snug_switched = Some(false);
                        should_restore_physical = true;
                    }
                }

                Some((
                    resolved,
                    displays,
                    target_is_virtual,
                    next_snug_switched,
                    should_restore_physical,
                ))
            })
            .await
            .ok()
            .flatten();

            let Some((
                resolved,
                displays,
                target_is_virtual,
                next_snug_switched,
                should_restore_physical,
            )) = outcome
            else {
                video_state
                    .display_reconcile_epoch
                    .fetch_add(1, Ordering::AcqRel);
                return;
            };
            let settle_epoch = {
                let _commit_guard = video_state
                    .display_commit_lock
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                if let Some(snug) = next_snug_switched {
                    video_state.snug_switched.store(snug, Ordering::Release);
                }
                video_state
                    .user_selected_display
                    .store(true, Ordering::Release);
                video_state
                    .wants_virtual_display
                    .store(target_is_virtual, Ordering::Release);
                video_state
                    .active_is_virtual
                    .store(target_is_virtual, Ordering::Release);
                *video_state
                    .active_display_id
                    .write()
                    .unwrap_or_else(|e| e.into_inner()) = resolved.clone();
                *video_state
                    .last_announced_displays
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = displays.clone();
                let next_epoch = video_state
                    .display_reconcile_epoch
                    .fetch_add(1, Ordering::AcqRel)
                    + 1;
                state.set_session_active_display(session_id, resolved.clone());
                state.set_session_wants_virtual_display(session_id, target_is_virtual);
                next_epoch
            };
            let st_sync = state.clone();
            let _ = tokio::task::spawn_blocking(move || st_sync.sync_snug_observation()).await;
            {
                let _commit_guard = video_state
                    .display_commit_lock
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                if video_state.display_reconcile_epoch.load(Ordering::Acquire) == settle_epoch {
                    video_state.force_refresh.store(true, Ordering::Release);
                    video_state.wake_notify.notify_waiters();
                    send_control_msg(
                        out_tx,
                        &DirectControlMsg::DisplayChanged {
                            displays: state.advertised_displays(&displays),
                            active_display_id: resolved.clone(),
                        },
                    );
                }
            }

            if should_restore_physical
                && !state.any_other_session_on_virtual_display(session_id, &displays)
            {
                let st_rest = state.clone();
                let d_rest = displays.clone();
                let target_rest = resolved.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    st_rest
                        .window_restore
                        .evacuate_and_restore_preserving_baseline(&d_rest, Some(&target_rest));
                })
                .await;

                let st_settle = state.clone();
                let vs_settle = video_state.clone();
                let sid_settle = session_id.to_string();
                let target_settle = resolved;
                let mut stop_settle = session_stop_rx.clone();
                let mut shutdown_settle = state.subscribe_shutdown();
                tokio::spawn(async move {
                    tokio::select! {
                        _ = tokio::time::sleep(Duration::from_millis(260)) => {}
                        _ = wait_watch_true(&mut stop_settle) => return,
                        _ = wait_watch_true(&mut shutdown_settle) => return,
                    }
                    if *stop_settle.borrow()
                        || st_settle.is_shutting_down()
                        || vs_settle.display_reconcile_epoch.load(Ordering::Acquire) != settle_epoch
                    {
                        return;
                    }
                    let _ = tokio::task::spawn_blocking(move || {
                        if st_settle.is_shutting_down()
                            || vs_settle.display_reconcile_epoch.load(Ordering::Acquire)
                                != settle_epoch
                        {
                            return;
                        }
                        let fresh = st_settle.refresh_displays_blocking();
                        if !st_settle.any_other_session_on_virtual_display(&sid_settle, &fresh) {
                            st_settle
                                .window_restore
                                .evacuate_and_restore_preserving_baseline(
                                    &fresh,
                                    Some(&target_settle),
                                );
                        }
                    })
                    .await;
                });
            }
            state.window_restore.schedule_compositor_heal();
        }
        DisplayTask::VirtualDisplay {
            action,
            width,
            height,
            scale_factor,
            preset,
            clarity,
        } => {
            enum VdOutcome {
                Removed {
                    displays: Vec<DisplayInfo>,
                },
                Selected {
                    display: DisplayInfo,
                    displays: Vec<DisplayInfo>,
                    emit_snug_toast: bool,
                },
                DeferredLocked,
                NoChange,
                Failed(VirtualDisplayError),
            }

            video_state
                .display_reconcile_epoch
                .fetch_add(1, Ordering::AcqRel);
            if matches!(action, VirtualDisplayAction::Ensure) {
                video_state
                    .wants_virtual_display
                    .store(true, Ordering::Release);
                state.set_session_wants_virtual_display(session_id, true);
            } else if matches!(action, VirtualDisplayAction::Remove) {
                state.clear_deferred_virtual_display(session_id);
                video_state
                    .wants_virtual_display
                    .store(false, Ordering::Release);
                state.set_session_wants_virtual_display(session_id, false);
            }
            let st = state.clone();
            let sid = session_id.to_string();
            let prev_active_id = video_state
                .active_display_id
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            let was_snug_switched = video_state.snug_switched.load(Ordering::Acquire);
            let screen_locked = video_state.screen_locked.load(Ordering::Acquire);
            let viewport_snap = video_state
                .controller_viewport
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            let vd_stop_rx = session_stop_rx.clone();

            let outcome = tokio::task::spawn_blocking(move || {
                if *vd_stop_rx.borrow() || st.is_shutting_down() {
                    return VdOutcome::NoChange;
                }
                match action {
                VirtualDisplayAction::Ensure => {
                    let pre_displays = st.refresh_displays_blocking();
                    if !st.fake_vdd {
                        let mut current_displays = pre_displays;
                        let snug_active = cfg!(target_os = "macos")
                            || detect_snug_companion_with_override(
                                &current_displays,
                                st.fake_snug_companion,
                            );
                        if snug_active && screen_locked {
                            if !st.fake_capture
                                && cfg!(target_os = "macos")
                                && is_snug_installed()
                                && !ensure_snug_companion_running()
                            {
                                eprintln!(
                                    "[iwr-host] snug companion warm-up deferred while locked"
                                );
                            }
                            st.sync_snug_observation();
                            return VdOutcome::NoChange;
                        }
                        if !snug_active
                            && should_defer_windows_vd_ensure_while_locked(
                                st.should_defer_windows_vd_on_lock(),
                                screen_locked,
                            )
                        {
                            st.set_deferred_virtual_display(
                                &sid,
                                DeferredVirtualDisplaySpec {
                                    width,
                                    height,
                                    scale_factor,
                                    preset,
                                    clarity,
                                },
                            );
                            return VdOutcome::DeferredLocked;
                        }
                        st.window_restore.observe_physical_windows(&current_displays);
                        let (target_w, target_h, target_scale) = match preset {
                            Some(
                                p @ (VirtualDisplayPreset::Phone
                                | VirtualDisplayPreset::Tablet
                                | VirtualDisplayPreset::Desktop),
                            ) => {
                                let (pw, ph, ps) = preset_dimensions(p, clarity);
                                (
                                    width.filter(|&w| w > 0).unwrap_or(pw),
                                    height.filter(|&h| h > 0).unwrap_or(ph),
                                    scale_factor
                                        .filter(|v| v.is_finite() && *v > 0.25)
                                        .unwrap_or(ps),
                                )
                            }
                            Some(VirtualDisplayPreset::Custom) => (
                                width.unwrap_or(1280),
                                height.unwrap_or(720),
                                scale_factor
                                    .filter(|v| v.is_finite() && *v > 0.25)
                                    .unwrap_or(1.0),
                            ),
                            None | Some(VirtualDisplayPreset::Auto) => {
                                match (width.filter(|&w| w > 0), height.filter(|&h| h > 0)) {
                                    (Some(w), Some(h)) => (
                                        w,
                                        h,
                                        scale_factor
                                            .filter(|v| v.is_finite() && *v > 0.25)
                                            .unwrap_or(2.0),
                                    ),
                                    _ => viewport_snap
                                        .as_ref()
                                        .map(viewport_to_physical)
                                        .unwrap_or((1920, 1080, 1.0)),
                                }
                            }
                        };
                        if snug_active {
                            let will_poll_snug = !st.fake_capture
                                && cfg!(target_os = "macos")
                                && is_snug_installed();
                            let snug_configured = if will_poll_snug {
                                load_snug_configured_screens()
                            } else {
                                Vec::new()
                            };
                            let snug_was_running = will_poll_snug && is_snug_running();
                            let poll_plan = compute_snug_poll_plan(&SnugPollInput {
                                displays: &current_displays,
                                configured: &snug_configured,
                                target_phys_w: target_w,
                                target_phys_h: target_h,
                                target_scale,
                                snug_was_running,
                            });
                            if let Some(best_id) = pick_best_snug_display(
                                &current_displays,
                                target_w,
                                target_h,
                                target_scale,
                            ) {
                                if let Some(disp) =
                                    current_displays.iter().find(|d| d.id == best_id).cloned()
                                {
                                    let compatible = is_snug_class_compatible(
                                        &disp,
                                        target_w,
                                        target_h,
                                        target_scale,
                                    );
                                    let mode_settled =
                                        is_snug_display_mode_settled(&disp, &snug_configured);
                                    let ready = compatible && mode_settled;
                                    if ready
                                        || !will_poll_snug
                                        || (mode_settled && poll_plan.ensure_wait_for_better == 0)
                                    {
                                        let emit_snug_toast = prev_active_id != disp.id;
                                        return VdOutcome::Selected {
                                            display: disp,
                                            displays: current_displays,
                                            emit_snug_toast,
                                        };
                                    }
                                }
                            }
                            if will_poll_snug && poll_plan.ensure_total_polls > 0 {
                                let _woke = ensure_snug_companion_running();
                                st.sync_snug_observation();
                                let max_wait_for_better = if st.fake_capture {
                                    1
                                } else {
                                    poll_plan.ensure_wait_for_better
                                };
                                for attempt in 0..poll_plan.ensure_total_polls {
                                    std::thread::sleep(Duration::from_millis(150));
                                    if *vd_stop_rx.borrow() || st.is_shutting_down() {
                                        return VdOutcome::NoChange;
                                    }
                                    current_displays = st.refresh_displays_blocking();
                                    if let Some(best_id) = pick_best_snug_display(
                                        &current_displays,
                                        target_w,
                                        target_h,
                                        target_scale,
                                    ) {
                                        if let Some(disp) = current_displays
                                            .iter()
                                            .find(|d| d.id == best_id)
                                            .cloned()
                                        {
                                            let compatible = is_snug_class_compatible(
                                                &disp,
                                                target_w,
                                                target_h,
                                                target_scale,
                                            );
                                            let ready = compatible
                                                && is_snug_display_mode_settled(
                                                    &disp,
                                                    &snug_configured,
                                                );
                                            if ready || attempt >= max_wait_for_better {
                                                let emit_snug_toast = prev_active_id != disp.id;
                                                return VdOutcome::Selected {
                                                    display: disp,
                                                    displays: current_displays,
                                                    emit_snug_toast,
                                                };
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    } else {
                        if should_defer_windows_vd_ensure_while_locked(
                            st.should_defer_windows_vd_on_lock(),
                            screen_locked,
                        ) {
                            st.set_deferred_virtual_display(
                                &sid,
                                DeferredVirtualDisplaySpec {
                                    width,
                                    height,
                                    scale_factor,
                                    preset,
                                    clarity,
                                },
                            );
                            return VdOutcome::DeferredLocked;
                        }
                        st.window_restore.observe_physical_windows(&pre_displays);
                    }
                    if *vd_stop_rx.borrow() || st.is_shutting_down() {
                        return VdOutcome::NoChange;
                    }
                    let vd = st.virtual_display.ensure_for_session_with_clarity_result(
                        &sid,
                        preset,
                        clarity,
                        width,
                        height,
                        scale_factor,
                    );
                    if *vd_stop_rx.borrow() || st.is_shutting_down() {
                        if vd.is_ok() {
                            st.virtual_display.remove_for_session(&sid);
                        }
                        return VdOutcome::NoChange;
                    }
                    let displays = st.refresh_displays_blocking();
                    match vd {
                        Ok(chosen) => {
                            st.clear_deferred_virtual_display(&sid);
                            let emit_snug_toast =
                                is_snug_display(&chosen) && prev_active_id != chosen.id;
                            VdOutcome::Selected {
                                display: chosen,
                                displays,
                                emit_snug_toast,
                            }
                        }
                        Err(err) => VdOutcome::Failed(err),
                    }
                }
                VirtualDisplayAction::Resize => {
                    if !st.fake_vdd {
                        let current_displays = st.refresh_displays_blocking();
                        let has_snug_display = current_displays.iter().any(is_snug_display);
                        let snug_mode = has_snug_display
                            || detect_snug_companion_with_override(
                                &current_displays,
                                st.fake_snug_companion,
                            )
                            || (cfg!(target_os = "macos")
                                && !st.fake_capture
                                && is_snug_installed());
                        if snug_mode {
                            if screen_locked {
                                st.sync_snug_observation();
                                return VdOutcome::NoChange;
                            }
                            let (res_w, res_h, res_scale) =
                                match (width.filter(|&w| w > 0), height.filter(|&h| h > 0)) {
                                    (Some(w), Some(h)) => (
                                        w,
                                        h,
                                        scale_factor
                                            .filter(|v| v.is_finite() && *v > 0.25)
                                            .unwrap_or(2.0),
                                    ),
                                    _ => viewport_snap
                                        .as_ref()
                                        .map(viewport_to_physical)
                                        .unwrap_or((0, 0, 1.0)),
                                };
                            if let Some(snug) = pick_best_snug_display(
                                &current_displays,
                                res_w,
                                res_h,
                                res_scale,
                            )
                            .and_then(|id| current_displays.iter().find(|d| d.id == id))
                            {
                                if prev_active_id == snug.id {
                                    return VdOutcome::NoChange;
                                }
                                return VdOutcome::Selected {
                                    display: snug.clone(),
                                    displays: current_displays,
                                    emit_snug_toast: false,
                                };
                            }
                            if was_snug_switched
                                || current_displays
                                    .iter()
                                    .any(|d| d.id == prev_active_id && is_snug_display(d))
                            {
                                return VdOutcome::NoChange;
                            }
                        }
                    }
                    if should_defer_windows_vd_ensure_while_locked(
                        st.should_defer_windows_vd_on_lock(),
                        screen_locked,
                    ) && !st.virtual_display.has_session(&sid)
                    {
                        st.set_deferred_virtual_display(
                            &sid,
                            DeferredVirtualDisplaySpec {
                                width,
                                height,
                                scale_factor,
                                preset,
                                clarity,
                            },
                        );
                        return VdOutcome::NoChange;
                    }
                    if *vd_stop_rx.borrow() || st.is_shutting_down() {
                        return VdOutcome::NoChange;
                    }
                    let vd = st.virtual_display.resize_for_session_with_clarity_result(
                        &sid,
                        preset,
                        clarity,
                        width,
                        height,
                        scale_factor,
                    );
                    if *vd_stop_rx.borrow() || st.is_shutting_down() {
                        if vd.is_ok() {
                            st.virtual_display.remove_for_session(&sid);
                        }
                        return VdOutcome::NoChange;
                    }
                    let displays = st.refresh_displays_blocking();
                    match vd {
                        Ok(chosen) => {
                            if is_snug_display(&chosen) && prev_active_id == chosen.id {
                                VdOutcome::NoChange
                            } else {
                                VdOutcome::Selected {
                                    display: chosen,
                                    displays,
                                    emit_snug_toast: false,
                                }
                            }
                        }
                        Err(err) => VdOutcome::Failed(err),
                    }
                }
                VirtualDisplayAction::Remove => {
                    let displays =
                        teardown_session_virtual_display_and_restore_windows(&st, &sid, None);
                    VdOutcome::Removed { displays }
                }
            }})
            .await
            .unwrap_or_else(|_| {
                VdOutcome::Failed(VirtualDisplayError::BackendUnavailable {
                    detail: "virtual display worker task panicked".to_string(),
                })
            });

            if *session_stop_rx.borrow() || state.is_shutting_down() {
                if matches!(outcome, VdOutcome::Selected { .. }) {
                    let st_rm = state.clone();
                    let sid_rm = session_id.to_string();
                    let _ = tokio::task::spawn_blocking(move || {
                        st_rm.virtual_display.remove_for_session(&sid_rm);
                    })
                    .await;
                }
                return;
            }

            let mut deferred_race_cleanup = false;
            let (commit_epoch, next_active, displays, snug_disp_name) = {
                let _commit_guard = video_state
                    .display_commit_lock
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                let (next_active, displays, snug_disp_name) = match outcome {
                    VdOutcome::NoChange => {
                        video_state
                            .display_reconcile_epoch
                            .fetch_add(1, Ordering::AcqRel);
                        return;
                    }
                    VdOutcome::DeferredLocked => {
                        video_state
                            .display_reconcile_epoch
                            .fetch_add(1, Ordering::AcqRel);
                        state.diag_log.log_event(
                            "virtual_display_deferred_locked",
                            &format!("sid={session_id} action={action:?}"),
                        );
                        let (level, code, text) = format_virtual_display_error_notice(
                            &VirtualDisplayError::ScreenLocked,
                            cfg!(target_os = "macos"),
                            cfg!(windows),
                            is_snug_installed(),
                        );
                        send_control_msg(
                            out_tx,
                            &DirectControlMsg::Notice {
                                level,
                                code: code.to_string(),
                                text,
                            },
                        );
                        return;
                    }
                    VdOutcome::Failed(err) => {
                        video_state
                            .display_reconcile_epoch
                            .fetch_add(1, Ordering::AcqRel);
                        state.diag_log.log_event(
                            "virtual_display_error",
                            &format!(
                                "sid={session_id} action={action:?} stage={} win32_error={:?}",
                                err.stage(),
                                err.win32_error()
                            ),
                        );
                        if matches!(action, VirtualDisplayAction::Ensure) {
                            state.clear_deferred_virtual_display(session_id);
                            video_state
                                .wants_virtual_display
                                .store(false, Ordering::Release);
                            state.set_session_wants_virtual_display(session_id, false);
                            let st_sync = state.clone();
                            drop(tokio::task::spawn_blocking(move || {
                                st_sync.sync_snug_observation()
                            }));
                        }
                        let (level, code, text) = format_virtual_display_error_notice(
                            &err,
                            cfg!(target_os = "macos"),
                            cfg!(windows),
                            is_snug_installed(),
                        );
                        send_control_msg(
                            out_tx,
                            &DirectControlMsg::Notice {
                                level,
                                code: code.to_string(),
                                text,
                            },
                        );
                        return;
                    }
                    VdOutcome::Removed { displays } => {
                        video_state
                            .user_selected_display
                            .store(false, Ordering::Release);
                        video_state
                            .wants_virtual_display
                            .store(false, Ordering::Release);
                        video_state
                            .snug_switched
                            .store(false, Ordering::Release);
                        state.set_session_wants_virtual_display(session_id, false);
                        (
                            select_primary_physical_display_id(&displays),
                            displays,
                            None,
                        )
                    }
                    VdOutcome::Selected {
                        display,
                        displays,
                        emit_snug_toast,
                    } => {
                        if should_defer_display_while_locked(
                            &display,
                            cfg!(windows) && !state.fake_capture,
                        ) && video_state.screen_locked.load(Ordering::Acquire)
                        {
                            video_state
                                .display_reconcile_epoch
                                .fetch_add(1, Ordering::AcqRel);
                            deferred_race_cleanup = true;
                            (String::new(), Vec::new(), None)
                        } else {
                            if matches!(action, VirtualDisplayAction::Ensure) {
                                video_state
                                    .user_selected_display
                                    .store(false, Ordering::Release);
                            }
                            if is_snug_display(&display) {
                                video_state.snug_switched.store(true, Ordering::Release);
                            }
                            let name = if emit_snug_toast {
                                Some(display.name)
                            } else {
                                None
                            };
                            (display.id, displays, name)
                        }
                    }
                };
                if deferred_race_cleanup {
                    (0, next_active, displays, snug_disp_name)
                } else {
                    let next_is_virtual = displays.iter().any(|d| {
                        d.id == next_active && (d.is_virtual == Some(true) || is_snug_display(d))
                    });
                    video_state
                        .active_is_virtual
                        .store(next_is_virtual, Ordering::Release);
                    *video_state
                        .active_display_id
                        .write()
                        .unwrap_or_else(|e| e.into_inner()) = next_active.clone();
                    *video_state
                        .last_announced_displays
                        .lock()
                        .unwrap_or_else(|e| e.into_inner()) = displays.clone();
                    let next_epoch = video_state
                        .display_reconcile_epoch
                        .fetch_add(1, Ordering::AcqRel)
                        + 1;
                    state.set_session_active_display(session_id, next_active.clone());
                    (next_epoch, next_active, displays, snug_disp_name)
                }
            };
            if deferred_race_cleanup {
                // Screen locked mid-creation: immediately tear down the newly allocated slot so
                // it cannot leak, record the deferred request, and notify the client gently.
                let st_rm = state.clone();
                let sid_rm = session_id.to_string();
                let _ = tokio::task::spawn_blocking(move || {
                    st_rm.virtual_display.remove_for_session(&sid_rm);
                })
                .await;
                state.set_deferred_virtual_display(
                    session_id,
                    DeferredVirtualDisplaySpec {
                        width,
                        height,
                        scale_factor,
                        preset,
                        clarity,
                    },
                );
                let (level, code, text) = format_virtual_display_error_notice(
                    &VirtualDisplayError::ScreenLocked,
                    cfg!(target_os = "macos"),
                    cfg!(windows),
                    is_snug_installed(),
                );
                send_control_msg(
                    out_tx,
                    &DirectControlMsg::Notice {
                        level,
                        code: code.to_string(),
                        text,
                    },
                );
                return;
            }
            let st_sync = state.clone();
            let _ = tokio::task::spawn_blocking(move || st_sync.sync_snug_observation()).await;
            {
                let _commit_guard = video_state
                    .display_commit_lock
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                if video_state.display_reconcile_epoch.load(Ordering::Acquire) == commit_epoch {
                    video_state.force_refresh.store(true, Ordering::Release);
                    video_state.wake_notify.notify_waiters();

                    state.emit_event(HostRuntimeEvent::VirtualDisplayChanged {
                        status: state.virtual_display_status(),
                    });
                    send_control_msg(
                        out_tx,
                        &DirectControlMsg::DisplayChanged {
                            displays: state.advertised_displays(&displays),
                            active_display_id: next_active,
                        },
                    );
                }
            }
            if let Some(name) = snug_disp_name {
                send_control_msg(
                    out_tx,
                    &DirectControlMsg::Notice {
                        level: NoticeLevel::Info,
                        code: "snug_display_active".to_string(),
                        text: format!("已切换至 Snug 虚拟屏：{name}"),
                    },
                );
            }
            state.window_restore.schedule_compositor_heal();
        }
    }
}

const MAX_ACTIVE_CLIPBOARD_IMAGES_PER_SESSION: usize = 2;

struct ActiveClipboardImageEntry {
    seq: u64,
    mime: ClipboardImageMime,
    total_bytes: u32,
    total_chunks: u16,
    next_chunk: u16,
    buf: Vec<u8>,
}

#[derive(Default)]
struct ActiveClipboardImageRx {
    next_seq: u64,
    entries: HashMap<String, ActiveClipboardImageEntry>,
}

struct CompletedClipboardImage {
    id: String,
    mime: ClipboardImageMime,
    bytes: Vec<u8>,
}

impl ActiveClipboardImageRx {
    fn start(
        &mut self,
        id: String,
        mime: ClipboardImageMime,
        total_bytes: u32,
        total_chunks: u16,
    ) -> Result<(), &'static str> {
        let expected_chunks = total_bytes.div_ceil(CLIPBOARD_IMAGE_SLICE_BYTES as u32);
        if !is_valid_clipboard_image_id(&id)
            || total_bytes == 0
            || (total_bytes as usize) > CLIPBOARD_IMAGE_MAX_BYTES
            || expected_chunks == 0
            || expected_chunks > u32::from(CLIPBOARD_IMAGE_MAX_CHUNKS)
            || u32::from(total_chunks) != expected_chunks
        {
            return Err("invalid_image_meta");
        }
        if !self.entries.contains_key(&id)
            && self.entries.len() >= MAX_ACTIVE_CLIPBOARD_IMAGES_PER_SESSION
        {
            if let Some(oldest_id) = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.seq)
                .map(|(k, _)| k.clone())
            {
                self.entries.remove(&oldest_id);
            }
        }
        self.next_seq = self.next_seq.saturating_add(1);
        self.entries.insert(
            id,
            ActiveClipboardImageEntry {
                seq: self.next_seq,
                mime,
                total_bytes,
                total_chunks,
                next_chunk: 0,
                buf: Vec::with_capacity(total_bytes as usize),
            },
        );
        Ok(())
    }

    fn push_chunk(
        &mut self,
        hdr: ClipboardImageChunkHeader,
        slice: &[u8],
    ) -> Result<Option<CompletedClipboardImage>, (String, &'static str)> {
        let Some(entry) = self.entries.get_mut(&hdr.id) else {
            return Err((hdr.id, "chunk_mismatch"));
        };
        if hdr.chunk_index != entry.next_chunk
            || hdr.total_chunks != entry.total_chunks
            || entry.buf.len().saturating_add(slice.len()) > entry.total_bytes as usize
        {
            self.entries.remove(&hdr.id);
            return Err((hdr.id, "chunk_mismatch"));
        }
        entry.buf.extend_from_slice(slice);
        entry.next_chunk = entry.next_chunk.saturating_add(1);
        if entry.next_chunk == entry.total_chunks {
            if let Some(done) = self.entries.remove(&hdr.id) {
                if done.buf.len() != done.total_bytes as usize {
                    return Err((hdr.id, "chunk_mismatch"));
                }
                return Ok(Some(CompletedClipboardImage {
                    id: hdr.id,
                    mime: done.mime,
                    bytes: done.buf,
                }));
            }
        }
        Ok(None)
    }

    fn remove(&mut self, id: &str) {
        self.entries.remove(id);
    }
}

fn run_blocking_text_focus_probe(
    state: &SharedHostState,
    video_state: &SessionVideoState,
    click_norm_x: f64,
    click_norm_y: f64,
) -> crate::text_focus::TextFocusProbeResult {
    let active_id = video_state
        .active_display_id
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let displays = state.cached_displays();
    let active_display = displays
        .iter()
        .find(|d| d.id == active_id)
        .or_else(|| displays.iter().find(|d| d.primary))
        .or_else(|| displays.first());
    let simulated = if state.fake_capture {
        state
            .simulated_text_focus
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    } else {
        None
    };
    crate::text_focus::probe_text_input_focus(
        state.capture.as_ref(),
        active_display,
        click_norm_x,
        click_norm_y,
        state.fake_capture,
        simulated.as_ref(),
    )
}

async fn run_text_focus_probe_task(
    gen: u64,
    click_norm_x: f64,
    click_norm_y: f64,
    video_state: Arc<SessionVideoState>,
    state: Arc<SharedHostState>,
    ctrl_tx: mpsc::UnboundedSender<CtrlOutboundItem>,
    stop_rx: watch::Receiver<bool>,
) {
    let still_valid = || {
        video_state.text_focus_enabled.load(Ordering::Acquire)
            && video_state.text_focus_gen.load(Ordering::Acquire) == gen
            && !*stop_rx.borrow()
            && !state.is_shutting_down()
            && !ctrl_tx.is_closed()
    };

    tokio::time::sleep(crate::text_focus::SAMPLE_1_DELAY).await;
    if !still_valid() {
        return;
    }

    let sample_one = {
        let st = state.clone();
        let vs = video_state.clone();
        tokio::task::spawn_blocking(move || {
            run_blocking_text_focus_probe(&st, &vs, click_norm_x, click_norm_y)
        })
        .await
    };
    let Ok(first) = sample_one else {
        return;
    };
    if !still_valid() {
        return;
    }

    let mut sent_early_true = false;
    if first.editable {
        send_control_msg(&ctrl_tx, &first.clone().into_control_msg());
        sent_early_true = true;
    }

    tokio::time::sleep(crate::text_focus::SAMPLE_2_DELAY).await;
    if !still_valid() {
        return;
    }

    let sample_two = {
        let st = state.clone();
        let vs = video_state.clone();
        tokio::task::spawn_blocking(move || {
            run_blocking_text_focus_probe(&st, &vs, click_norm_x, click_norm_y)
        })
        .await
    };
    let Ok(second) = sample_two else {
        return;
    };
    if !still_valid() {
        return;
    }

    let changed_since_early = second.editable != first.editable
        || second.element_id != first.element_id
        || second.caret_rect != first.caret_rect;
    if !sent_early_true || changed_since_early {
        send_control_msg(&ctrl_tx, &second.into_control_msg());
    }
}

fn auth_dialog_can_interact(state: &SharedHostState, session_eligible: bool) -> bool {
    session_eligible
        && (state.fake_input.is_some()
            || state.auth_dialog.is_simulated_override()
            || iwr_input::macos_accessibility_permitted())
}

struct AuthDialogPollReq<'a> {
    state: &'a Arc<SharedHostState>,
    tracker: &'a Arc<Mutex<SessionAuthDialogTracker>>,
    ctrl_tx: &'a mpsc::UnboundedSender<CtrlOutboundItem>,
    term_state: &'a SessionTerminalState,
    displays_override: Option<Vec<DisplayInfo>>,
    screen_locked: bool,
    session_eligible: bool,
}

fn needs_auth_dialog_display_refresh(
    displays: &[DisplayInfo],
    dialog: &DetectedAuthDialog,
) -> bool {
    displays.is_empty()
        || (displays.len() == 1 && displays[0].id == "synthetic-0")
        || !displays
            .iter()
            .any(|d| display_intersects_dialog(dialog, d))
}

async fn poll_and_send_auth_dialog(req: AuthDialogPollReq<'_>) {
    if !req.session_eligible {
        return;
    }
    let st = req.state.clone();
    let tr = req.tracker.clone();
    let ts = req.term_state.clone();
    let used_cached_displays = req.displays_override.is_none();
    let mut displays = req
        .displays_override
        .unwrap_or_else(|| st.cached_displays());
    let screen_locked = req.screen_locked;
    let can_interact = auth_dialog_can_interact(&st, true);
    if let Ok(Some(msg)) = tokio::task::spawn_blocking(move || {
        let allow_capture =
            st.auth_dialog.is_simulated_override() || ts.should_intercept_host_auth_dialog();
        let detected = if screen_locked || !allow_capture {
            None
        } else {
            st.auth_dialog.detect_active()
        };
        if let Some(ref dialog) = detected {
            let woke = st.auth_dialog.maybe_wake_asleep_display(&st.screen_lock);
            if woke || (used_cached_displays && needs_auth_dialog_display_refresh(&displays, dialog))
            {
                displays = st.refresh_displays_blocking();
            }
        }
        poll_auth_dialog_step(
            &tr,
            AuthDialogPollContext {
                auth_dialog: &st.auth_dialog,
                detected,
                capturer: st.capture.as_ref(),
                displays: &displays,
                screen_locked,
                can_interact,
            },
        )
    })
    .await
    {
        send_control_msg(req.ctrl_tx, &msg);
    }
}

fn check_live_screen_lock(
    state: &Arc<SharedHostState>,
    video_state: &SessionVideoState,
    term_state: &SessionTerminalState,
) -> ScreenLockStatus {
    let allow_unlock = state
        .config
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .allow_remote_unlock;
    let lock_status = state.screen_lock.detect_status(allow_unlock);
    video_state
        .screen_locked
        .store(lock_status.locked, Ordering::Release);
    if lock_status.locked {
        term_state.close_all();
    }
    lock_status
}

#[allow(clippy::too_many_arguments)]
fn handle_session_control(
    session_id: &str,
    mode: SessionMode,
    permissions: Permissions,
    ctrl: DirectControlMsg,
    video_state: &Arc<SessionVideoState>,
    file_state: &Arc<Mutex<SessionFileState>>,
    term_state: &SessionTerminalState,
    clipboard_image_rx: &mut ActiveClipboardImageRx,
    active_downloads: &Arc<Mutex<HashMap<String, DownloadFlowState>>>,
    ctrl_tx: &mpsc::UnboundedSender<CtrlOutboundItem>,
    bulk_tx: &mpsc::UnboundedSender<BulkOutboundItem>,
    workbench_tx: &mpsc::UnboundedSender<WorkbenchTask>,
    display_tx: &mpsc::UnboundedSender<DisplayTask>,
    control_tasks: &mut JoinSet<()>,
    session_stop_rx: &watch::Receiver<bool>,
    state: &Arc<SharedHostState>,
) -> bool {
    let can_control = permissions.control && mode == SessionMode::Control;
    let can_terminal =
        permissions.terminal && matches!(mode, SessionMode::Terminal | SessionMode::Control);
    let out_tx = ctrl_tx;

    match ctrl {
        DirectControlMsg::Ping { ts } => {
            send_control_msg(out_tx, &DirectControlMsg::Pong { ts });
        }
        DirectControlMsg::Pong { .. } => {}
        DirectControlMsg::SetAudio { enabled } => {
            video_state
                .user_wants_audio
                .store(enabled, Ordering::Release);
            state
                .resume_store
                .save_user_wants_audio(session_id, enabled);
            let permitted = !matches!(mode, SessionMode::File | SessionMode::Terminal)
                && permissions.audio
                && state.is_share_audio_enabled();
            let active = enabled && permitted;
            let prev_audio = video_state.audio_enabled.swap(active, Ordering::AcqRel);
            if prev_audio != active {
                state.diag_log.log_event(
                    "audio_state",
                    &format!("sid={session_id} active={active} reason=client_toggle"),
                );
            }
            let st_audio = state.clone();
            let vs_audio = video_state.clone();
            let sid_audio = session_id.to_string();
            let stop_rx_audio = session_stop_rx.clone();
            control_tasks.spawn(async move {
                let _ = tokio::task::spawn_blocking(move || {
                    if *stop_rx_audio.borrow() || st_audio.is_shutting_down() {
                        return;
                    }
                    let desired = vs_audio.audio_enabled.load(Ordering::Acquire)
                        && st_audio.is_share_audio_enabled();
                    st_audio.audio_hub.set_session_listening(&sid_audio, desired);
                    if desired && (*stop_rx_audio.borrow() || st_audio.is_shutting_down()) {
                        st_audio.audio_hub.set_session_listening(&sid_audio, false);
                    }
                })
                .await;
            });
        }
        DirectControlMsg::CursorShape { .. } | DirectControlMsg::TextInputFocus { .. } => {}
        DirectControlMsg::StreamCaps {
            tiled_codec,
            h264_codec,
            max_inflight,
            lossless_settle,
            cursor_shape,
            text_focus,
            output_scale_permille,
        } => {
            let clamped_scale = output_scale_permille.unwrap_or(1000).clamp(250, 1000);
            let clamped_inflight = u32::from(max_inflight).clamp(2, 8);
            let prev_tiled = video_state
                .tiled_codec
                .swap(tiled_codec, Ordering::AcqRel);
            let prev_h264 = video_state
                .h264_codec
                .swap(h264_codec, Ordering::AcqRel);
            video_state
                .max_inflight
                .store(clamped_inflight, Ordering::Release);
            if prev_h264 != h264_codec || prev_tiled != tiled_codec {
                state.diag_log.log_event(
                    "stream_caps",
                    &format!(
                        "sid={session_id} h264={h264_codec} tiled={tiled_codec} max_inflight={clamped_inflight} scale={clamped_scale}"
                    ),
                );
            }
            video_state
                .lossless_settle
                .store(lossless_settle, Ordering::Release);
            video_state
                .cursor_shape_enabled
                .store(cursor_shape, Ordering::Release);
            video_state
                .text_focus_enabled
                .store(text_focus, Ordering::Release);
            video_state
                .output_scale_permille
                .store(clamped_scale, Ordering::Release);
            if !text_focus {
                video_state.text_focus_gen.fetch_add(1, Ordering::AcqRel);
            }
            video_state.force_refresh.store(true, Ordering::Release);
            video_state.wake_notify.notify_waiters();
        }
        DirectControlMsg::Hangup { .. } => {
            return false;
        }
        DirectControlMsg::VideoAck { seq } => {
            let sent = video_state.sent_frame_seq.load(Ordering::Acquire);
            let clamped = seq.min(sent);
            let prev = video_state
                .acked_frame_seq
                .fetch_max(clamped, Ordering::AcqRel);
            if clamped > prev {
                let max_inflight = video_state.max_inflight.load(Ordering::Acquire).clamp(2, 8);
                let inflight = {
                    let mut abr = video_state.abr.lock().unwrap_or_else(|e| e.into_inner());
                    abr.on_video_ack(clamped, sent, max_inflight, Instant::now());
                    abr.inflight_count()
                };
                video_state
                    .inflight_motion
                    .store(inflight, Ordering::Release);
                video_state.wake_notify.notify_waiters();
            }
        }
        DirectControlMsg::SelectDisplay { display_id } => {
            if !matches!(mode, SessionMode::File | SessionMode::Terminal) {
                let _ = display_tx.send(DisplayTask::SelectDisplay { display_id });
            }
        }
        DirectControlMsg::ClientViewport {
            width,
            height,
            scale_factor,
        } => {
            if !can_control {
                return true;
            }
            let clamped = ClientViewport {
                width: width.clamp(240, 7680),
                height: height.clamp(240, 7680),
                scale_factor: if scale_factor.is_finite() {
                    scale_factor.clamp(0.5, 4.0)
                } else {
                    1.0
                },
            };
            let unchanged = {
                let mut guard = video_state
                    .controller_viewport
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                let same = guard.as_ref().is_some_and(|prev| {
                    prev.width == clamped.width
                        && prev.height == clamped.height
                        && (prev.scale_factor - clamped.scale_factor).abs() < 1e-6
                });
                if !same {
                    *guard = Some(clamped.clone());
                }
                same
            };
            if !unchanged {
                state.set_session_viewport(session_id, clamped);
                if !video_state.user_selected_display.load(Ordering::Acquire) {
                    let _ = display_tx.send(DisplayTask::ReconcileViewport);
                } else if state.snug_writer.path().is_some() {
                    let _ = display_tx.send(DisplayTask::SyncSnugObservation);
                }
            }
        }
        DirectControlMsg::SetQuality { quality } => {
            video_state
                .user_overrode_quality
                .store(true, Ordering::Release);
            *video_state
                .quality
                .write()
                .unwrap_or_else(|e| e.into_inner()) = quality;
            video_state
                .abr
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .reset();
            video_state.force_refresh.store(true, Ordering::Release);
            video_state.wake_notify.notify_waiters();
        }
        DirectControlMsg::Clipboard { text } => {
            if permissions.clipboard
                && state.is_clipboard_sync_enabled()
                && !check_live_screen_lock(state, video_state, term_state).locked
            {
                state.clipboard.write_from_controller(&text);
                state.broadcast_control(&DirectControlMsg::Clipboard { text }, Some(session_id));
            }
        }
        DirectControlMsg::ClipboardPull { req_id } => {
            if !permissions.clipboard || !state.is_clipboard_sync_enabled() {
                send_control_msg(
                    out_tx,
                    &DirectControlMsg::ClipboardPullResult {
                        req_id,
                        text: None,
                        error: Some("permission_denied".to_string()),
                    },
                );
                return true;
            }
            let st_clip = state.clone();
            let vs_clip = video_state.clone();
            let ts_clip = term_state.clone();
            let reply_tx = out_tx.clone();
            control_tasks.spawn(async move {
                let res = tokio::task::spawn_blocking(move || {
                    if check_live_screen_lock(&st_clip, &vs_clip, &ts_clip).locked {
                        return Err("Host OS is locked; unlock the device first.".to_string());
                    }
                    let text_res = st_clip.clipboard.read_current();
                    let img_png = st_clip.clipboard.read_image_png();
                    Ok((text_res, img_png))
                })
                .await;
                let reply = match res {
                    Ok(Ok((text_res, img_png))) => {
                        let mut sent_image = false;
                        if let Some(png) = img_png {
                            if let Some(encoded) = encode_clipboard_image_stream(None, &png) {
                                send_encoded_clipboard_image(&reply_tx, &encoded);
                                sent_image = true;
                            }
                        }
                        match text_res {
                            Ok(text) => DirectControlMsg::ClipboardPullResult {
                                req_id,
                                text: Some(text),
                                error: None,
                            },
                            Err(_) if sent_image => DirectControlMsg::ClipboardPullResult {
                                req_id,
                                text: Some(String::new()),
                                error: None,
                            },
                            Err(err) => DirectControlMsg::ClipboardPullResult {
                                req_id,
                                text: None,
                                error: Some(err),
                            },
                        }
                    }
                    Ok(Err(err)) => DirectControlMsg::ClipboardPullResult {
                        req_id,
                        text: None,
                        error: Some(err),
                    },
                    Err(err) => DirectControlMsg::ClipboardPullResult {
                        req_id,
                        text: None,
                        error: Some(format!("clipboard pull failed: {err}")),
                    },
                };
                send_control_msg(&reply_tx, &reply);
            });
        }
        DirectControlMsg::ClipboardImagePull { req_id } => {
            if !permissions.clipboard || !state.is_clipboard_sync_enabled() {
                send_control_msg(
                    out_tx,
                    &DirectControlMsg::ClipboardImageResult {
                        id: req_id,
                        ok: false,
                        error: Some("clipboard_disabled".to_string()),
                    },
                );
                return true;
            }
            let st_clip = state.clone();
            let vs_clip = video_state.clone();
            let ts_clip = term_state.clone();
            let reply_tx = out_tx.clone();
            control_tasks.spawn(async move {
                let res = tokio::task::spawn_blocking(move || {
                    if check_live_screen_lock(&st_clip, &vs_clip, &ts_clip).locked {
                        return Err("Host OS is locked; unlock the device first.".to_string());
                    }
                    Ok(st_clip.clipboard.read_image_png())
                })
                .await;
                match res {
                    Ok(Ok(Some(png))) => {
                        if let Some(encoded) =
                            encode_clipboard_image_stream(Some(req_id.as_str()), &png)
                        {
                            send_encoded_clipboard_image(&reply_tx, &encoded);
                        } else {
                            send_control_msg(
                                &reply_tx,
                                &DirectControlMsg::ClipboardImageResult {
                                    id: req_id,
                                    ok: false,
                                    error: Some("image_too_large".to_string()),
                                },
                            );
                        }
                    }
                    Ok(Ok(None)) => {
                        send_control_msg(
                            &reply_tx,
                            &DirectControlMsg::ClipboardImageResult {
                                id: req_id,
                                ok: false,
                                error: Some("no_image".to_string()),
                            },
                        );
                    }
                    Ok(Err(err)) => {
                        send_control_msg(
                            &reply_tx,
                            &DirectControlMsg::ClipboardImageResult {
                                id: req_id,
                                ok: false,
                                error: Some(err),
                            },
                        );
                    }
                    Err(err) => {
                        send_control_msg(
                            &reply_tx,
                            &DirectControlMsg::ClipboardImageResult {
                                id: req_id,
                                ok: false,
                                error: Some(format!("clipboard image pull failed: {err}")),
                            },
                        );
                    }
                }
            });
        }
        DirectControlMsg::ClipboardImageStart {
            id,
            mime,
            total_bytes,
            total_chunks,
        } => {
            if !permissions.clipboard || !state.is_clipboard_sync_enabled() {
                clipboard_image_rx.remove(&id);
                send_control_msg(
                    out_tx,
                    &DirectControlMsg::ClipboardImageResult {
                        id,
                        ok: false,
                        error: Some("clipboard_disabled".to_string()),
                    },
                );
                return true;
            }
            if check_live_screen_lock(state, video_state, term_state).locked {
                clipboard_image_rx.remove(&id);
                send_control_msg(
                    out_tx,
                    &DirectControlMsg::ClipboardImageResult {
                        id,
                        ok: false,
                        error: Some("Host OS is locked; unlock the device first.".to_string()),
                    },
                );
                return true;
            }
            if let Err(err) = clipboard_image_rx.start(id.clone(), mime, total_bytes, total_chunks)
            {
                send_control_msg(
                    out_tx,
                    &DirectControlMsg::ClipboardImageResult {
                        id,
                        ok: false,
                        error: Some(err.to_string()),
                    },
                );
            }
        }
        DirectControlMsg::Special { action } => {
            if can_control {
                let allowed_while_locked =
                    matches!(action, SpecialAction::CtrlAltDel | SpecialAction::LockScreen);
                if allowed_while_locked
                    || !check_live_screen_lock(state, video_state, term_state).locked
                {
                    state.remote_input.note_remote_input();
                    state.input_dispatcher.special(action);
                }
            }
        }
        DirectControlMsg::VirtualDisplay {
            action,
            width,
            height,
            scale_factor,
            preset,
            clarity,
        } => {
            if can_control {
                let _ = display_tx.send(DisplayTask::VirtualDisplay {
                    action,
                    width,
                    height,
                    scale_factor,
                    preset,
                    clarity,
                });
            }
        }
        DirectControlMsg::PrivacyCurtain { enabled } => {
            if can_control {
                let st = state.clone();
                let sid = session_id.to_string();
                let reply_tx = out_tx.clone();
                let stop_rx = session_stop_rx.clone();
                control_tasks.spawn(async move {
                    let res = tokio::task::spawn_blocking(move || {
                        if *stop_rx.borrow() || st.is_shutting_down() {
                            return None;
                        }
                        let curtain = st.privacy_curtain.get();
                        st.diag_log.log_event(
                            "privacy_curtain_req",
                            &format!(
                                "source=client sid={sid} enabled={enabled} policy={:?}",
                                curtain.policy()
                            ),
                        );
                        let (effective, changed) = curtain.set_session(&sid, enabled);
                        if *stop_rx.borrow() || st.is_shutting_down() {
                            curtain.release_session(&sid);
                            return None;
                        }
                        let failed_to_enable = enabled && !effective;
                        if failed_to_enable {
                            st.diag_log.log_event(
                                "privacy_curtain_exit",
                                &format!("sid={sid} reason=apply_failed"),
                            );
                        } else if changed && !effective {
                            st.diag_log.log_event(
                                "privacy_curtain_exit",
                                &format!("sid={sid} reason=client_off"),
                            );
                        }
                        if changed {
                            st.emit_event(HostRuntimeEvent::PrivacyCurtainChanged {
                                enabled: effective,
                            });
                            st.emit_event(HostRuntimeEvent::VirtualDisplayChanged {
                                status: st.virtual_display_status(),
                            });
                            st.broadcast_control(
                                &DirectControlMsg::PrivacyState { enabled: effective },
                                Some(&sid),
                            );
                        }
                        Some((effective, failed_to_enable))
                    })
                    .await;
                    if let Ok(Some((effective, failed_to_enable))) = res {
                        send_control_msg(
                            &reply_tx,
                            &DirectControlMsg::PrivacyState { enabled: effective },
                        );
                        if failed_to_enable {
                            send_control_msg(
                                &reply_tx,
                                &DirectControlMsg::Notice {
                                    level: NoticeLevel::Warn,
                                    code: "privacy_curtain_failed".to_string(),
                                    text: "无法开启隐私屏：未能成功遮蔽远端物理显示器，请检查主机显示状态后重试。".to_string(),
                                },
                            );
                        }
                    }
                });
            }
        }
        DirectControlMsg::WindowList { req_id } => {
            if !can_control {
                send_control_msg(
                    out_tx,
                    &DirectControlMsg::WindowListResult {
                        req_id,
                        windows: None,
                        error: Some("permission_denied".to_string()),
                    },
                );
                return true;
            }
            if check_live_screen_lock(state, video_state, term_state).locked {
                send_control_msg(
                    out_tx,
                    &DirectControlMsg::WindowListResult {
                        req_id,
                        windows: Some(Vec::new()),
                        error: Some("Host OS is locked.".to_string()),
                    },
                );
                return true;
            }
            let active_id = video_state
                .active_display_id
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            let _ = workbench_tx.send(WorkbenchTask::List { req_id, active_id });
        }
        DirectControlMsg::WindowAction { window_id, action } => {
            if can_control && !check_live_screen_lock(state, video_state, term_state).locked {
                let active_id = video_state
                    .active_display_id
                    .read()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                let _ = workbench_tx.send(WorkbenchTask::Action {
                    window_id,
                    action,
                    active_id,
                });
            }
        }
        DirectControlMsg::AppList { req_id } => {
            if req_id.is_empty() || req_id.len() > 255 {
                send_control_msg(
                    out_tx,
                    &DirectControlMsg::AppListResult {
                        req_id,
                        apps: None,
                        error: Some("invalid req_id".to_string()),
                    },
                );
                return true;
            }
            if !can_control {
                send_control_msg(
                    out_tx,
                    &DirectControlMsg::AppListResult {
                        req_id,
                        apps: None,
                        error: Some("permission_denied".to_string()),
                    },
                );
                return true;
            }
            if check_live_screen_lock(state, video_state, term_state).locked {
                send_control_msg(
                    out_tx,
                    &DirectControlMsg::AppListResult {
                        req_id,
                        apps: Some(Vec::new()),
                        error: Some("Host OS is locked.".to_string()),
                    },
                );
                return true;
            }
            let st_apps = state.clone();
            let reply_tx = out_tx.clone();
            control_tasks.spawn(async move {
                let res = tokio::task::spawn_blocking(move || st_apps.workbench.list_installed_apps())
                    .await;
                let reply = match res {
                    Ok(Ok(apps)) => DirectControlMsg::AppListResult {
                        req_id,
                        apps: Some(apps),
                        error: None,
                    },
                    Ok(Err(err)) => DirectControlMsg::AppListResult {
                        req_id,
                        apps: None,
                        error: Some(err),
                    },
                    Err(err) => DirectControlMsg::AppListResult {
                        req_id,
                        apps: None,
                        error: Some(format!("app list task failed: {err}")),
                    },
                };
                send_control_msg(&reply_tx, &reply);
            });
        }
        DirectControlMsg::AppLaunch { req_id, app_id } => {
            if req_id.is_empty() || req_id.len() > 255 || app_id.is_empty() || app_id.len() > 512 {
                send_control_msg(
                    out_tx,
                    &DirectControlMsg::AppLaunchResult {
                        req_id,
                        app_id,
                        ok: false,
                        window_id: None,
                        error: Some("invalid app-launch parameters".to_string()),
                    },
                );
                return true;
            }
            if !can_control {
                send_control_msg(
                    out_tx,
                    &DirectControlMsg::AppLaunchResult {
                        req_id,
                        app_id,
                        ok: false,
                        window_id: None,
                        error: Some("permission_denied".to_string()),
                    },
                );
                return true;
            }
            if check_live_screen_lock(state, video_state, term_state).locked {
                send_control_msg(
                    out_tx,
                    &DirectControlMsg::AppLaunchResult {
                        req_id,
                        app_id,
                        ok: false,
                        window_id: None,
                        error: Some("Host OS is locked.".to_string()),
                    },
                );
                return true;
            }
            let active_id = video_state
                .active_display_id
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            let active_is_virt_flag = video_state.active_is_virtual.load(Ordering::Acquire);
            let st_launch = state.clone();
            let reply_tx = out_tx.clone();
            control_tasks.spawn(async move {
                let app_id_task = app_id.clone();
                let res = tokio::task::spawn_blocking(move || {
                    let displays = st_launch.refresh_displays_blocking();
                    st_launch.window_restore.observe_physical_windows(&displays);
                    let (active_bounds, _) =
                        st_launch.resolve_workbench_bounds(&active_id, &displays);
                    let active_is_cropped =
                        st_launch.virtual_display.crop_for_display(&active_id).is_some();
                    let active_is_virtual = active_is_virt_flag
                        || displays.iter().any(|d| {
                            d.id == active_id && (d.is_virtual == Some(true) || is_snug_display(d))
                        });
                    st_launch.workbench.launch_installed_app(
                        &app_id_task,
                        active_bounds,
                        active_is_virtual,
                        active_is_cropped,
                        &st_launch.window_restore,
                        &displays,
                    )
                })
                .await;
                let reply = match res {
                    Ok(Ok(window_id)) => DirectControlMsg::AppLaunchResult {
                        req_id,
                        app_id,
                        ok: true,
                        window_id,
                        error: None,
                    },
                    Ok(Err(err)) => DirectControlMsg::AppLaunchResult {
                        req_id,
                        app_id,
                        ok: false,
                        window_id: None,
                        error: Some(err),
                    },
                    Err(err) => DirectControlMsg::AppLaunchResult {
                        req_id,
                        app_id,
                        ok: false,
                        window_id: None,
                        error: Some(format!("app launch task failed: {err}")),
                    },
                };
                send_control_msg(&reply_tx, &reply);
            });
        }
        DirectControlMsg::CaptureShot { req_id } => {
            if req_id.is_empty() || req_id.len() > 255 {
                send_control_msg(
                    out_tx,
                    &DirectControlMsg::CaptureShotResult {
                        req_id,
                        width: None,
                        height: None,
                        total_chunks: None,
                        error: Some("invalid screenshot req_id".to_string()),
                    },
                );
                return true;
            }
            if !(can_control || mode == SessionMode::View) {
                send_control_msg(
                    out_tx,
                    &DirectControlMsg::CaptureShotResult {
                        req_id,
                        width: None,
                        height: None,
                        total_chunks: None,
                        error: Some("permission_denied".to_string()),
                    },
                );
                return true;
            }
            struct CaptureShotSlotGuard(Arc<AtomicUsize>);
            impl Drop for CaptureShotSlotGuard {
                fn drop(&mut self) {
                    self.0.fetch_sub(1, Ordering::AcqRel);
                }
            }
            let slot_counter = Arc::clone(&video_state.capture_shot_inflight);
            let mut acquired = false;
            let mut cur = slot_counter.load(Ordering::Acquire);
            while cur < MAX_INFLIGHT_CAPTURE_SHOTS_PER_SESSION {
                match slot_counter.compare_exchange_weak(
                    cur,
                    cur + 1,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                ) {
                    Ok(_) => {
                        acquired = true;
                        break;
                    }
                    Err(actual) => cur = actual,
                }
            }
            if !acquired {
                send_control_msg(
                    out_tx,
                    &DirectControlMsg::CaptureShotResult {
                        req_id,
                        width: None,
                        height: None,
                        total_chunks: None,
                        error: Some("screenshot busy: too many concurrent requests".to_string()),
                    },
                );
                return true;
            }
            let slot_guard = CaptureShotSlotGuard(slot_counter);
            let active_id = video_state
                .active_display_id
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            let st_for_shot = state.clone();
            let vs_for_shot = video_state.clone();
            let ts_for_shot = term_state.clone();
            let reply_tx = out_tx.clone();
            let shot_bulk_tx = bulk_tx.clone();
            control_tasks.spawn(async move {
                let _slot_guard = slot_guard;
                let captured = tokio::task::spawn_blocking(move || {
                    if check_live_screen_lock(&st_for_shot, &vs_for_shot, &ts_for_shot).locked {
                        return Err("Host OS is locked.".to_string());
                    }
                    let (mut raw, captured_active) = match st_for_shot.capture.capture_rgba(&active_id) {
                        Ok(frame) => (frame, true),
                        Err(err) => {
                            if active_id != "primary" {
                                let fresh = st_for_shot.refresh_displays_blocking();
                                let gone = !fresh.iter().any(|d| d.id == active_id);
                                if gone && !st_for_shot.privacy_curtain().is_active() {
                                    (st_for_shot.capture.capture_rgba("primary")?, false)
                                } else {
                                    return Err(err);
                                }
                            } else {
                                return Err(err);
                            }
                        }
                    };
                    if captured_active {
                        if let Some(crop) = st_for_shot.virtual_display.crop_for_display(&active_id)
                        {
                            crop_rgba_frame(&mut raw, crop)?;
                        }
                    }
                    let png = encode_lossless_png(&raw)?;
                    Ok::<(u32, u32, Vec<u8>), String>((raw.width, raw.height, png))
                })
                .await;

                match captured {
                    Ok(Ok((w, h, png_bytes))) => {
                        if png_bytes.len() > SCREENSHOT_MAX_BYTES
                            || w > u32::from(u16::MAX)
                            || h > u32::from(u16::MAX)
                        {
                            send_control_msg(
                                &reply_tx,
                                &DirectControlMsg::CaptureShotResult {
                                    req_id,
                                    width: None,
                                    height: None,
                                    total_chunks: None,
                                    error: Some("screenshot exceeds size limits".to_string()),
                                },
                            );
                            return;
                        }
                        let slices: Vec<&[u8]> = png_bytes.chunks(SCREENSHOT_SLICE_BYTES).collect();
                        let Ok(total_chunks) = u16::try_from(slices.len().max(1)) else {
                            send_control_msg(
                                &reply_tx,
                                &DirectControlMsg::CaptureShotResult {
                                    req_id,
                                    width: None,
                                    height: None,
                                    total_chunks: None,
                                    error: Some("too many screenshot chunks".to_string()),
                                },
                            );
                            return;
                        };

                        send_control_msg(
                            &reply_tx,
                            &DirectControlMsg::CaptureShotResult {
                                req_id: req_id.clone(),
                                width: Some(w),
                                height: Some(h),
                                total_chunks: Some(total_chunks),
                                error: None,
                            },
                        );

                        for (idx, slice) in slices.iter().enumerate() {
                            let hdr = ScreenshotChunkHeader {
                                req_id: req_id.clone(),
                                chunk_idx: idx as u16,
                                total_chunks,
                                width: w as u16,
                                height: h as u16,
                            };
                            if let Ok(chunk_payload) = hdr.encode_chunk(slice) {
                                let _ = shot_bulk_tx.send(BulkOutboundItem::Frame {
                                    channel: CHAN_SCREENSHOT,
                                    payload: chunk_payload,
                                });
                            }
                            if idx % 4 == 3 {
                                tokio::task::yield_now().await;
                            }
                        }
                    }
                    Ok(Err(err)) => {
                        send_control_msg(
                            &reply_tx,
                            &DirectControlMsg::CaptureShotResult {
                                req_id,
                                width: None,
                                height: None,
                                total_chunks: None,
                                error: Some(err),
                            },
                        );
                    }
                    Err(err) => {
                        send_control_msg(
                            &reply_tx,
                            &DirectControlMsg::CaptureShotResult {
                                req_id,
                                width: None,
                                height: None,
                                total_chunks: None,
                                error: Some(format!("screenshot worker failed: {err}")),
                            },
                        );
                    }
                }
            });
        }
        DirectControlMsg::FsList { req_id, path } => {
            if !permissions.files {
                send_control_msg(
                    out_tx,
                    &DirectControlMsg::FsListResult {
                        req_id,
                        result: None,
                        error: Some("files_permission_denied".to_string()),
                    },
                );
                return true;
            }
            let root = state.files.download_dir().to_path_buf();
            let sandbox = state.files.sandbox_files();
            let st_fs = state.clone();
            let vs_fs = video_state.clone();
            let ts_fs = term_state.clone();
            let reply_tx = out_tx.clone();
            control_tasks.spawn(async move {
                let res = tokio::task::spawn_blocking(move || {
                    if check_live_screen_lock(&st_fs, &vs_fs, &ts_fs).locked {
                        return Err("Host OS is locked; unlock the device first.".to_string());
                    }
                    files::fs_list(&root, path.as_deref(), sandbox)
                })
                .await;
                let reply = match res {
                    Ok(Ok(listing)) => DirectControlMsg::FsListResult {
                        req_id,
                        result: Some(listing),
                        error: None,
                    },
                    Ok(Err(err)) => DirectControlMsg::FsListResult {
                        req_id,
                        result: None,
                        error: Some(err),
                    },
                    Err(err) => DirectControlMsg::FsListResult {
                        req_id,
                        result: None,
                        error: Some(format!("fs-list failed: {err}")),
                    },
                };
                send_control_msg(&reply_tx, &reply);
            });
        }
        DirectControlMsg::FsMkdir {
            req_id,
            parent,
            name,
        } => {
            if !permissions.files {
                send_control_msg(
                    out_tx,
                    &DirectControlMsg::FsMkdirResult {
                        req_id,
                        path: None,
                        error: Some("permission_denied".to_string()),
                    },
                );
                return true;
            }
            let root = state.files.download_dir().to_path_buf();
            let sandbox = state.files.sandbox_files();
            let st_fs = state.clone();
            let vs_fs = video_state.clone();
            let ts_fs = term_state.clone();
            let reply_tx = out_tx.clone();
            control_tasks.spawn(async move {
                let res = tokio::task::spawn_blocking(move || {
                    if check_live_screen_lock(&st_fs, &vs_fs, &ts_fs).locked {
                        return Err("Host OS is locked; unlock the device first.".to_string());
                    }
                    files::fs_mkdir(&root, parent.as_deref(), &name, sandbox)
                })
                .await;
                let reply = match res {
                    Ok(Ok(created_path)) => DirectControlMsg::FsMkdirResult {
                        req_id,
                        path: Some(created_path),
                        error: None,
                    },
                    Ok(Err(err)) => DirectControlMsg::FsMkdirResult {
                        req_id,
                        path: None,
                        error: Some(err),
                    },
                    Err(err) => DirectControlMsg::FsMkdirResult {
                        req_id,
                        path: None,
                        error: Some(format!("fs-mkdir failed: {err}")),
                    },
                };
                send_control_msg(&reply_tx, &reply);
            });
        }
        DirectControlMsg::FileOffer {
            id,
            name,
            size,
            target_dir,
            offset,
        } => {
            if !permissions.files {
                send_control_msg(
                    out_tx,
                    &DirectControlMsg::FileReject {
                        id,
                        reason: "files_permission_denied".to_string(),
                    },
                );
                return true;
            }
            if check_live_screen_lock(state, video_state, term_state).locked {
                send_control_msg(
                    out_tx,
                    &DirectControlMsg::FileReject {
                        id,
                        reason: "Host OS is locked; unlock the device first.".to_string(),
                    },
                );
                return true;
            }
            let start_res = file_state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .start_upload_with_offset(
                    state.files.download_dir(),
                    id.clone(),
                    &name,
                    size,
                    target_dir.as_deref(),
                    offset,
                    state.files.sandbox_files(),
                );
            match start_res {
                Ok(accepted_offset) => send_control_msg(
                    out_tx,
                    &DirectControlMsg::FileAccept {
                        id,
                        offset: accepted_offset,
                    },
                ),
                Err(reason) => {
                    send_control_msg(out_tx, &DirectControlMsg::FileReject { id, reason })
                }
            }
        }
        DirectControlMsg::FileEnd { id } => {
            if permissions.files {
                if check_live_screen_lock(state, video_state, term_state).locked {
                    file_state
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .cancel_upload(&id);
                    send_control_msg(
                        out_tx,
                        &DirectControlMsg::FileCancel {
                            id,
                            reason: "Host OS is locked; unlock the device first.".to_string(),
                        },
                    );
                    return true;
                }
                let finish_res = file_state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .finish_upload(state.files.rename_lock(), &id);
                match finish_res {
                    Ok(saved_path) => {
                        send_control_msg(
                            out_tx,
                            &DirectControlMsg::FileDone {
                                id,
                                path: saved_path,
                            },
                        );
                    }
                    Err(reason) => {
                        send_control_msg(out_tx, &DirectControlMsg::FileCancel { id, reason });
                    }
                }
            }
        }
        DirectControlMsg::FileCancel { id, .. } => {
            file_state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .cancel_upload(&id);
            let cancel_dl = {
                let mut guard = active_downloads.lock().unwrap_or_else(|e| e.into_inner());
                guard.remove(&id)
            };
            if let Some(flow) = cancel_dl {
                flow.cancelled.store(true, Ordering::Release);
                flow.ack_notify.notify_waiters();
            }
        }
        DirectControlMsg::FileAck { id, bytes } => {
            if permissions.files && bytes > 0 {
                let flow = {
                    let guard = active_downloads.lock().unwrap_or_else(|e| e.into_inner());
                    guard.get(&id).cloned()
                };
                if let Some(flow) = flow {
                    let mut cur = flow.inflight.load(Ordering::Acquire);
                    while let Err(next) = flow.inflight.compare_exchange_weak(
                        cur,
                        cur.saturating_sub(bytes),
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    ) {
                        cur = next;
                    }
                    flow.ack_notify.notify_waiters();
                }
            }
        }
        DirectControlMsg::FileRequest {
            id,
            path,
            offset: req_offset,
        } => {
            if !permissions.files {
                send_control_msg(
                    out_tx,
                    &DirectControlMsg::FileReject {
                        id,
                        reason: "files_permission_denied".to_string(),
                    },
                );
                return true;
            }
            if id.is_empty() || id.len() > 255 {
                send_control_msg(
                    out_tx,
                    &DirectControlMsg::FileReject {
                        id,
                        reason: "invalid_transfer_id".to_string(),
                    },
                );
                return true;
            }
            if check_live_screen_lock(state, video_state, term_state).locked {
                send_control_msg(
                    out_tx,
                    &DirectControlMsg::FileCancel {
                        id,
                        reason: "Host OS is locked; unlock the device first.".to_string(),
                    },
                );
                return true;
            }
            let flow = DownloadFlowState {
                inflight: Arc::new(AtomicU64::new(0)),
                ack_notify: Arc::new(Notify::new()),
                cancelled: Arc::new(AtomicBool::new(false)),
            };
            {
                let mut guard = active_downloads.lock().unwrap_or_else(|e| e.into_inner());
                if guard.contains_key(&id) {
                    send_control_msg(
                        out_tx,
                        &DirectControlMsg::FileReject {
                            id,
                            reason: "duplicate_transfer_id".to_string(),
                        },
                    );
                    return true;
                }
                if guard.len() >= files::MAX_CONCURRENT_TRANSFERS {
                    send_control_msg(
                        out_tx,
                        &DirectControlMsg::FileReject {
                            id,
                            reason: "too_many_concurrent_transfers".to_string(),
                        },
                    );
                    return true;
                }
                guard.insert(id.clone(), flow.clone());
            }

            let root = state.files.download_dir().to_path_buf();
            let sandbox = state.files.sandbox_files();
            let dl_map = active_downloads.clone();
            let dl_ctrl_tx = ctrl_tx.clone();
            let dl_bulk_tx = bulk_tx.clone();
            let dl_stop_rx = session_stop_rx.clone();
            let dl_shutdown_rx = state.subscribe_shutdown();
            let dl_vs = video_state.clone();
            control_tasks.spawn(async move {
                let prep = tokio::task::spawn_blocking(move || {
                    let mut target = files::prepare_download_target(&root, &path, sandbox)?;
                    match &mut target {
                        PreparedDownload::RegularFile { size, .. } => {
                            if req_offset.unwrap_or(0) > *size {
                                return Err(
                                    "download resume offset exceeds file size".to_string()
                                );
                            }
                        }
                        PreparedDownload::DirectoryZip { stream, size, .. } => {
                            let start_off = req_offset.unwrap_or(0);
                            if start_off > *size {
                                return Err(
                                    "download resume offset exceeds archive size".to_string()
                                );
                            }
                            if start_off > 0 {
                                stream.seek_to(start_off)?;
                            }
                        }
                    }
                    Ok(target)
                })
                .await;
                if flow.cancelled.load(Ordering::Acquire)
                    || *dl_stop_rx.borrow()
                    || *dl_shutdown_rx.borrow()
                {
                    dl_map.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
                    return;
                }
                if dl_vs.screen_locked.load(Ordering::Acquire) {
                    if !flow.cancelled.swap(true, Ordering::AcqRel) {
                        send_control_msg(
                            &dl_ctrl_tx,
                            &DirectControlMsg::FileCancel {
                                id: id.clone(),
                                reason: "Host OS is locked; unlock the device first.".to_string(),
                            },
                        );
                    }
                    dl_map.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
                    return;
                }
                let prepared = match prep {
                    Ok(Ok(target)) => target,
                    Ok(Err(reason)) => {
                        dl_map.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
                        send_control_msg(&dl_ctrl_tx, &DirectControlMsg::FileReject { id, reason });
                        return;
                    }
                    Err(err) => {
                        dl_map.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
                        send_control_msg(
                            &dl_ctrl_tx,
                            &DirectControlMsg::FileReject {
                                id,
                                reason: format!("download worker error: {err}"),
                            },
                        );
                        return;
                    }
                };

                stream_file_download(
                    id,
                    prepared,
                    req_offset,
                    flow,
                    dl_map,
                    dl_ctrl_tx,
                    dl_bulk_tx,
                    dl_stop_rx,
                    dl_shutdown_rx,
                    dl_vs,
                )
                .await;
            });
        }
        DirectControlMsg::FileAccept { .. } | DirectControlMsg::FileDone { .. } => {}
        DirectControlMsg::TermOpen {
            id,
            cols,
            rows,
            cwd,
        } => {
            if !can_terminal {
                send_control_msg(
                    out_tx,
                    &DirectControlMsg::TermReady {
                        id,
                        ok: false,
                        shell: None,
                        error: Some("terminal permission denied".to_string()),
                    },
                );
                return true;
            }
            let ts = term_state.clone();
            let st = state.clone();
            let vs = video_state.clone();
            let reply_tx = out_tx.clone();
            let req = TerminalOpenRequest {
                id,
                cols,
                rows,
                cwd,
            };
            control_tasks.spawn(async move {
                let _ = tokio::task::spawn_blocking(move || {
                    let lock_status = check_live_screen_lock(&st, &vs, &ts);
                    if lock_status.locked {
                        send_control_msg(
                            &reply_tx,
                            &DirectControlMsg::TermReady {
                                id: req.id,
                                ok: false,
                                shell: None,
                                error: Some(
                                    "Host OS is locked; unlock the device first.".to_string(),
                                ),
                            },
                        );
                        send_control_msg(
                            &reply_tx,
                            &DirectControlMsg::ScreenLockState {
                                locked: true,
                                can_unlock: lock_status.can_unlock,
                                requires_service: lock_status.requires_service,
                                remaining_attempts: Some(
                                    st.screen_lock.remaining_attempts(&vs.peer_ip),
                                ),
                            },
                        );
                        return;
                    }
                    ts.open_terminal(req);
                    vs.auth_dialog_wake.notify_one();
                })
                .await;
            });
        }
        DirectControlMsg::TermResize { id, cols, rows } => {
            if can_terminal && !check_live_screen_lock(state, video_state, term_state).locked {
                term_state.resize_terminal(&id, cols, rows);
            }
        }
        DirectControlMsg::TermClose { id } => {
            if can_terminal {
                term_state.close_terminal(&id);
            }
        }
        DirectControlMsg::TermReady { .. } | DirectControlMsg::TermExit { .. } => {}
        DirectControlMsg::WakeDisplay => {
            let allow_unlock = state
                .config
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .allow_remote_unlock;
            if matches!(mode, SessionMode::Control | SessionMode::View) || allow_unlock {
                video_state.force_refresh.store(true, Ordering::Release);
                video_state.wake_notify.notify_waiters();
                let st = state.clone();
                control_tasks.spawn(async move {
                    let _ = tokio::task::spawn_blocking(move || {
                        if st.privacy_curtain.get().is_active() {
                            st.diag_log
                                .log_event("privacy_curtain_exit", "reason=wake_display");
                            st.trigger_local_privacy_exit();
                        }
                        st.wake_display();
                        st.window_restore.schedule_compositor_heal();
                    })
                    .await;
                });
            }
        }
        DirectControlMsg::HostAuthDialogAction {
            req_id,
            dialog_id,
            op,
        } => {
            if !(can_control || can_terminal) {
                send_control_msg(
                    out_tx,
                    &DirectControlMsg::HostAuthDialogActionResult {
                        req_id,
                        ok: false,
                        active: false,
                        error: Some("permission_denied".to_string()),
                    },
                );
                return true;
            }
            let st = state.clone();
            let vs = video_state.clone();
            let ts = term_state.clone();
            let reply_tx = out_tx.clone();
            control_tasks.spawn(async move {
                let res = tokio::task::spawn_blocking(move || {
                    let lock_status = check_live_screen_lock(&st, &vs, &ts);
                    let res = execute_auth_dialog_action(
                        AuthDialogActionRequest {
                            req_id,
                            dialog_id,
                            op,
                        },
                        AuthDialogActionContext {
                            auth_dialog: &st.auth_dialog,
                            input: st.input_dispatcher.backend().as_ref(),
                            remote_input: &st.remote_input,
                            use_fake_input: st.fake_input.is_some(),
                            screen_locked: lock_status.locked,
                        },
                    );
                    vs.auth_dialog_wake.notify_one();
                    res
                })
                .await;
                if let Ok(msg) = res {
                    send_control_msg(&reply_tx, &msg);
                }
            });
        }
        DirectControlMsg::UnlockOs { mut password } => {
            let can_unlock_session =
                can_control || can_terminal || (permissions.files && mode == SessionMode::File);
            if !can_unlock_session {
                // SAFETY: Overwriting UTF-8 bytes with 0x00 preserves valid UTF-8 before clearing.
                unsafe {
                    password.as_bytes_mut().fill(0);
                }
                password.clear();
                send_control_msg(
                    out_tx,
                    &DirectControlMsg::UnlockOsResult {
                        ok: false,
                        locked: video_state.screen_locked.load(Ordering::Acquire),
                        remaining_attempts: 0,
                        error: Some("permission_denied".to_string()),
                    },
                );
                return true;
            }
            let st = state.clone();
            let vs = video_state.clone();
            let peer_ip = video_state.peer_ip.clone();
            let reply_tx = out_tx.clone();
            let disp_tx = display_tx.clone();
            control_tasks.spawn(async move {
                let res = tokio::task::spawn_blocking(move || {
                    let started = Instant::now();
                    let allow_unlock = st
                        .config
                        .read()
                        .unwrap_or_else(|e| e.into_inner())
                        .allow_remote_unlock;
                    st.remote_input.note_remote_input();
                    let result = st.screen_lock.attempt_unlock(
                        &peer_ip,
                        password,
                        allow_unlock,
                        st.input_dispatcher.backend().as_ref(),
                    );
                    st.remote_input.note_remote_input();
                    let status = st.screen_lock.detect_status(allow_unlock);
                    let remaining = st.screen_lock.remaining_attempts(&peer_ip);
                    let duration_ms = started.elapsed().as_millis();
                    let unlocked_ok = matches!(
                        result,
                        DirectControlMsg::UnlockOsResult { ok: true, .. }
                    );
                    st.diag_log.log_event(
                        "unlock_attempt",
                        &format!(
                            "sid={} ok={} locked_after={} can_unlock={} requires_service={:?} duration_ms={}",
                            vs.session_id,
                            unlocked_ok,
                            status.locked,
                            status.can_unlock,
                            status.requires_service,
                            duration_ms
                        ),
                    );
                    vs.screen_locked.store(status.locked, Ordering::Release);
                    let should_reconcile = !status.locked
                        && vs.can_control
                        && !vs.user_selected_display.load(Ordering::Acquire);
                    (result, status, remaining, should_reconcile)
                })
                .await;
                if let Ok((result, status, remaining, should_reconcile)) = res {
                    send_control_msg(&reply_tx, &result);
                    send_control_msg(
                        &reply_tx,
                        &DirectControlMsg::ScreenLockState {
                            locked: status.locked,
                            can_unlock: status.can_unlock,
                            requires_service: status.requires_service,
                            remaining_attempts: Some(remaining),
                        },
                    );
                    if should_reconcile {
                        if let Err(err) = disp_tx.send(DisplayTask::ReconcileViewport) {
                            eprintln!("[iwr-host] post-unlock display reconcile skipped: {err}");
                        }
                    }
                }
            });
        }
        _ => {}
    }

    true
}

fn cancel_active_transfers_on_lock(
    file_state: &Arc<Mutex<SessionFileState>>,
    active_downloads: &Arc<Mutex<HashMap<String, DownloadFlowState>>>,
    ctrl_tx: &mpsc::UnboundedSender<CtrlOutboundItem>,
) {
    let upload_ids = file_state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .abort_all_ids();
    for id in upload_ids {
        send_control_msg(
            ctrl_tx,
            &DirectControlMsg::FileCancel {
                id,
                reason: "Host OS is locked; unlock the device first.".to_string(),
            },
        );
    }
    let cancelled_downloads: Vec<(String, DownloadFlowState)> = {
        let mut guard = active_downloads.lock().unwrap_or_else(|e| e.into_inner());
        guard.drain().collect()
    };
    for (id, flow) in cancelled_downloads {
        if !flow.cancelled.swap(true, Ordering::AcqRel) {
            flow.ack_notify.notify_waiters();
            send_control_msg(
                ctrl_tx,
                &DirectControlMsg::FileCancel {
                    id,
                    reason: "Host OS is locked; unlock the device first.".to_string(),
                },
            );
        } else {
            flow.ack_notify.notify_waiters();
        }
    }
}

enum DownloadReader {
    Regular(tokio::fs::File),
    Zip(Option<crate::files_zip::StoreZipStream>),
}

#[allow(clippy::too_many_arguments)]
async fn stream_file_download(
    id: String,
    prepared: PreparedDownload,
    req_offset: Option<u64>,
    flow: DownloadFlowState,
    dl_map: Arc<Mutex<HashMap<String, DownloadFlowState>>>,
    ctrl_tx: mpsc::UnboundedSender<CtrlOutboundItem>,
    bulk_tx: mpsc::UnboundedSender<BulkOutboundItem>,
    mut stop_rx: watch::Receiver<bool>,
    mut shutdown_rx: watch::Receiver<bool>,
    video_state: Arc<SessionVideoState>,
) {
    const DOWNLOAD_ACK_STALL_TIMEOUT: Duration = Duration::from_secs(30);

    let start_offset = req_offset.unwrap_or(0);
    let (mut reader, name, size) = match prepared {
        PreparedDownload::RegularFile { path, name, size } => {
            let mut file = match tokio::fs::File::open(&path).await {
                Ok(f) => f,
                Err(err) => {
                    send_control_msg(
                        &ctrl_tx,
                        &DirectControlMsg::FileReject {
                            id: id.clone(),
                            reason: format!("cannot open file: {err}"),
                        },
                    );
                    dl_map.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
                    return;
                }
            };
            if start_offset > 0 {
                if let Err(err) = file.seek(std::io::SeekFrom::Start(start_offset)).await {
                    send_control_msg(
                        &ctrl_tx,
                        &DirectControlMsg::FileReject {
                            id: id.clone(),
                            reason: format!("cannot seek file: {err}"),
                        },
                    );
                    dl_map.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
                    return;
                }
            }
            (DownloadReader::Regular(file), name, size)
        }
        PreparedDownload::DirectoryZip { stream, name, size } => {
            (DownloadReader::Zip(Some(stream)), name, size)
        }
    };

    send_control_msg(
        &ctrl_tx,
        &DirectControlMsg::FileOffer {
            id: id.clone(),
            name,
            size,
            target_dir: None,
            offset: req_offset,
        },
    );

    let mut buf = vec![0u8; FILE_CHUNK_BYTES];
    let mut offset = start_offset;
    let mut chunks_since_flush = 0usize;

    while offset < size {
        while flow.inflight.load(Ordering::Acquire) >= FILE_DOWNLOAD_WINDOW_BYTES {
            if flow.cancelled.load(Ordering::Acquire)
                || ctrl_tx.is_closed()
                || bulk_tx.is_closed()
                || *stop_rx.borrow()
                || *shutdown_rx.borrow()
            {
                dl_map.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
                return;
            }
            if video_state.screen_locked.load(Ordering::Acquire) {
                if !flow.cancelled.swap(true, Ordering::AcqRel) {
                    send_control_msg(
                        &ctrl_tx,
                        &DirectControlMsg::FileCancel {
                            id: id.clone(),
                            reason: "Host OS is locked; unlock the device first.".to_string(),
                        },
                    );
                }
                dl_map.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
                return;
            }
            let notified = flow.ack_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if flow.inflight.load(Ordering::Acquire) < FILE_DOWNLOAD_WINDOW_BYTES
                || flow.cancelled.load(Ordering::Acquire)
            {
                continue;
            }
            let timed_out = tokio::select! {
                _ = wait_watch_true(&mut stop_rx) => {
                    dl_map.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
                    return;
                }
                _ = wait_watch_true(&mut shutdown_rx) => {
                    dl_map.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
                    return;
                }
                _ = &mut notified => false,
                _ = tokio::time::sleep(DOWNLOAD_ACK_STALL_TIMEOUT) => true,
            };
            if timed_out {
                flow.cancelled.store(true, Ordering::Release);
                send_control_msg(
                    &ctrl_tx,
                    &DirectControlMsg::FileCancel {
                        id: id.clone(),
                        reason: "download_flow_timeout".to_string(),
                    },
                );
                dl_map.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
                return;
            }
        }

        if flow.cancelled.load(Ordering::Acquire)
            || ctrl_tx.is_closed()
            || bulk_tx.is_closed()
            || *stop_rx.borrow()
            || *shutdown_rx.borrow()
        {
            dl_map.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
            return;
        }
        if video_state.screen_locked.load(Ordering::Acquire) {
            if !flow.cancelled.swap(true, Ordering::AcqRel) {
                send_control_msg(
                    &ctrl_tx,
                    &DirectControlMsg::FileCancel {
                        id: id.clone(),
                        reason: "Host OS is locked; unlock the device first.".to_string(),
                    },
                );
            }
            dl_map.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
            return;
        }
        let to_read = (size - offset).min(FILE_CHUNK_BYTES as u64) as usize;
        let n = match &mut reader {
            DownloadReader::Regular(file) => match file.read(&mut buf[..to_read]).await {
                Ok(0) => break,
                Ok(n) => n,
                Err(err) => {
                    send_control_msg(
                        &ctrl_tx,
                        &DirectControlMsg::FileCancel {
                            id: id.clone(),
                            reason: format!("read error: {err}"),
                        },
                    );
                    dl_map.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
                    return;
                }
            },
            DownloadReader::Zip(zip_slot) => {
                let Some(mut stream) = zip_slot.take() else {
                    break;
                };
                let mut moved_buf = std::mem::take(&mut buf);
                if moved_buf.len() < to_read {
                    moved_buf.resize(FILE_CHUNK_BYTES, 0);
                }
                let join_res = tokio::task::spawn_blocking(move || {
                    let res = stream.read_chunk(&mut moved_buf[..to_read]);
                    (stream, moved_buf, res)
                })
                .await;
                match join_res {
                    Ok((returned_stream, _returned_buf, Ok(0))) => {
                        *zip_slot = Some(returned_stream);
                        break;
                    }
                    Ok((returned_stream, returned_buf, Ok(n))) => {
                        *zip_slot = Some(returned_stream);
                        buf = returned_buf;
                        n
                    }
                    Ok((_returned_stream, _returned_buf, Err(err))) => {
                        send_control_msg(
                            &ctrl_tx,
                            &DirectControlMsg::FileCancel {
                                id: id.clone(),
                                reason: format!("zip read error: {err}"),
                            },
                        );
                        dl_map.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
                        return;
                    }
                    Err(err) => {
                        send_control_msg(
                            &ctrl_tx,
                            &DirectControlMsg::FileCancel {
                                id: id.clone(),
                                reason: format!("zip worker error: {err}"),
                            },
                        );
                        dl_map.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
                        return;
                    }
                }
            }
        };

        let Ok(chunk_frame) = FileChunkHeader {
            id: id.clone(),
            offset,
        }
        .encode_chunk(&buf[..n]) else {
            break;
        };

        if bulk_tx
            .send(BulkOutboundItem::Frame {
                channel: CHAN_FILE,
                payload: chunk_frame,
            })
            .is_err()
        {
            dl_map.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
            return;
        }

        flow.inflight.fetch_add(n as u64, Ordering::AcqRel);
        offset += n as u64;
        chunks_since_flush += 1;
        if chunks_since_flush >= 16 {
            chunks_since_flush = 0;
            let (ftx, frx) = oneshot::channel();
            if bulk_tx.send(BulkOutboundItem::FlushNotify(ftx)).is_err() || frx.await.is_err() {
                dl_map.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
                return;
            }
        }
    }

    if !flow.cancelled.load(Ordering::Acquire) {
        if offset == size {
            // Drain all queued bulk CHAN_FILE chunks before sending prioritized FileEnd on ctrl_tx.
            let (ftx, frx) = oneshot::channel();
            if bulk_tx.send(BulkOutboundItem::FlushNotify(ftx)).is_ok()
                && frx.await.is_ok()
                && !flow.cancelled.load(Ordering::Acquire)
            {
                if video_state.screen_locked.load(Ordering::Acquire) {
                    if !flow.cancelled.swap(true, Ordering::AcqRel) {
                        send_control_msg(
                            &ctrl_tx,
                            &DirectControlMsg::FileCancel {
                                id: id.clone(),
                                reason: "Host OS is locked; unlock the device first.".to_string(),
                            },
                        );
                    }
                } else {
                    send_control_msg(&ctrl_tx, &DirectControlMsg::FileEnd { id: id.clone() });
                }
            }
        } else {
            send_control_msg(
                &ctrl_tx,
                &DirectControlMsg::FileCancel {
                    id: id.clone(),
                    reason: "file truncated during read".to_string(),
                },
            );
        }
    }
    dl_map.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
}

fn is_transient_secure_desktop_error(err: &str) -> bool {
    let lower = err.to_ascii_lowercase();
    if lower.contains("cgdisplaycreateimage returned null")
        || lower.contains("macos_screen_permission_denied")
        || lower.contains("sck_")
    {
        return false;
    }
    lower.contains("bitblt screen capture failed (error 5)")
        || lower.contains("bitblt screen capture failed (error 6)")
        || lower.contains("getdc(desktop) returned null")
        || lower.contains("access denied")
        || lower.contains("access_denied")
        || lower.contains("0x80070005")
        || lower.contains("dxgi_error_access_lost")
        || lower.contains("0x887a0026")
}

struct PollDisplayReconcileInput<'a> {
    displays: &'a [DisplayInfo],
    current_active: &'a str,
    can_control: bool,
    user_selected: bool,
    wants_virtual_display: bool,
    snug_switched: bool,
    locked_now: bool,
    defer_virtual_on_lock: bool,
    privacy_curtain_active: bool,
    snug_now: bool,
    session_virtual_display_id: Option<&'a str>,
    session_elapsed: Duration,
    unlocked_attach_until: Option<Instant>,
    now: Instant,
    fake_capture: bool,
    viewport: Option<&'a ClientViewport>,
}

struct PollDisplayReconcileDecision {
    next_active: String,
    auto_switched_to_snug: bool,
    reset_snug_switched: bool,
}

fn resolve_poll_display_reconcile(
    input: &PollDisplayReconcileInput<'_>,
) -> PollDisplayReconcileDecision {
    let active_entry = input.displays.iter().find(|d| d.id == input.current_active);
    if input.locked_now {
        if active_entry.is_none() {
            if input.privacy_curtain_active {
                return PollDisplayReconcileDecision {
                    next_active: input.current_active.to_string(),
                    auto_switched_to_snug: false,
                    reset_snug_switched: false,
                };
            }
            return PollDisplayReconcileDecision {
                next_active: select_primary_physical_display_id(input.displays),
                auto_switched_to_snug: false,
                reset_snug_switched: input.snug_switched,
            };
        }
        if active_entry
            .is_some_and(|d| should_defer_display_while_locked(d, input.defer_virtual_on_lock))
            && !input.user_selected
        {
            return PollDisplayReconcileDecision {
                next_active: select_primary_physical_display_id(input.displays),
                auto_switched_to_snug: false,
                reset_snug_switched: input.snug_switched,
            };
        }
        return PollDisplayReconcileDecision {
            next_active: input.current_active.to_string(),
            auto_switched_to_snug: false,
            reset_snug_switched: false,
        };
    }

    let (vp_phys_w, vp_phys_h, vp_scale) = input
        .viewport
        .map(viewport_to_physical)
        .unwrap_or((0, 0, 1.0));
    if active_entry.is_none() {
        let next_active = if input.privacy_curtain_active {
            input.current_active.to_string()
        } else if input.wants_virtual_display {
            input
                .session_virtual_display_id
                .filter(|id| input.displays.iter().any(|d| d.id == *id))
                .map(str::to_string)
                .or_else(|| pick_best_snug_display(input.displays, vp_phys_w, vp_phys_h, vp_scale))
                .unwrap_or_else(|| select_primary_display_id(input.displays))
        } else {
            input
                .session_virtual_display_id
                .filter(|id| input.displays.iter().any(|d| d.id == *id))
                .map(str::to_string)
                .unwrap_or_else(|| select_primary_physical_display_id(input.displays))
        };
        return PollDisplayReconcileDecision {
            next_active,
            auto_switched_to_snug: false,
            reset_snug_switched: false,
        };
    }

    let allow_initial_attach = input.snug_now
        || input.session_elapsed <= Duration::from_secs(10)
        || input
            .unlocked_attach_until
            .is_some_and(|deadline| input.now <= deadline);
    if input.can_control && !input.user_selected && allow_initial_attach {
        if let Some(vd_id) = input
            .session_virtual_display_id
            .filter(|id| *id != input.current_active && input.displays.iter().any(|d| d.id == *id))
        {
            return PollDisplayReconcileDecision {
                next_active: vd_id.to_string(),
                auto_switched_to_snug: false,
                reset_snug_switched: false,
            };
        }
    }
    let recently_unlocked = input
        .unlocked_attach_until
        .is_some_and(|deadline| {
            deadline.saturating_duration_since(input.now) > Duration::from_millis(6500)
        });
    if let Some(target_id) = resolve_snug_reconcile_target(&SnugReconcileContext {
        displays: input.displays,
        current_active: input.current_active,
        can_control: input.can_control,
        user_selected: input.user_selected,
        wants_virtual_display: input.wants_virtual_display,
        snug_switched: input.snug_switched,
        allow_initial_attach,
        viewport: input.viewport,
        defer_unsettled_snug: !input.fake_capture
            && (input.session_elapsed < Duration::from_millis(3500) || recently_unlocked),
    }) {
        return PollDisplayReconcileDecision {
            next_active: target_id,
            auto_switched_to_snug: true,
            reset_snug_switched: false,
        };
    }

    PollDisplayReconcileDecision {
        next_active: input.current_active.to_string(),
        auto_switched_to_snug: false,
        reset_snug_switched: false,
    }
}

struct DisplayPollLoopTracker {
    prev_poll_locked: bool,
    unlocked_attach_until: Option<Instant>,
    last_can_unlock: bool,
    last_requires_service: Option<bool>,
    last_virtual_ids: Vec<String>,
    auth_dialog_tracker: Arc<Mutex<SessionAuthDialogTracker>>,
}

struct DisplayPollSessionCtx<'a> {
    state: &'a Arc<SharedHostState>,
    video_state: &'a Arc<SessionVideoState>,
    ctrl_tx: &'a mpsc::UnboundedSender<CtrlOutboundItem>,
    display_tx: Option<&'a mpsc::UnboundedSender<DisplayTask>>,
    term_state: &'a SessionTerminalState,
    file_state: &'a Arc<Mutex<SessionFileState>>,
    active_downloads: &'a Arc<Mutex<HashMap<String, DownloadFlowState>>>,
    can_poll_auth_dialog: bool,
    defer_virtual_on_lock: bool,
}

async fn run_display_poll_tick(
    ctx: &DisplayPollSessionCtx<'_>,
    tracker: &mut DisplayPollLoopTracker,
) {
    let epoch_before = ctx
        .video_state
        .display_reconcile_epoch
        .load(Ordering::Acquire);
    let st_for_refresh = ctx.state.clone();
    let Ok((fresh_displays, virtual_status, lock_status)) = tokio::task::spawn_blocking(move || {
        st_for_refresh.refresh_win32_uipi_fallback_token_if_due();
        let fresh = st_for_refresh.refresh_displays_blocking();
        let vd_status = st_for_refresh.virtual_display_status();
        let has_virtual = !vd_status.displays.is_empty()
            || fresh
                .iter()
                .any(|d| d.is_virtual == Some(true) || is_snug_display(d));
        if has_virtual || st_for_refresh.virtual_display.is_taskbar_guard_engaged() {
            st_for_refresh.sync_windows_virtual_taskbar();
        }
        let allow_unlock = st_for_refresh
            .config
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .allow_remote_unlock;
        let lock_status = st_for_refresh.screen_lock.detect_status(allow_unlock);
        (fresh, vd_status, lock_status)
    })
    .await
    else {
        return;
    };

    let locked_now = lock_status.locked;
    let just_unlocked = tracker.prev_poll_locked && !locked_now;
    tracker.prev_poll_locked = locked_now;
    if locked_now {
        tracker.unlocked_attach_until = None;
    } else if just_unlocked {
        tracker.unlocked_attach_until = Some(Instant::now() + Duration::from_secs(10));
    }

    let prev_locked = ctx
        .video_state
        .screen_locked
        .swap(locked_now, Ordering::AcqRel);
    if locked_now {
        ctx.term_state.close_all();
        cancel_active_transfers_on_lock(ctx.file_state, ctx.active_downloads, ctx.ctrl_tx);
    }
    let policy_changed = tracker.last_can_unlock != lock_status.can_unlock
        || tracker.last_requires_service != lock_status.requires_service;
    tracker.last_can_unlock = lock_status.can_unlock;
    tracker.last_requires_service = lock_status.requires_service;
    if prev_locked != locked_now || policy_changed {
        ctx.state.diag_log.log_event(
            "screen_lock_transition",
            &format!(
                "sid={} prev_locked={} locked={} can_unlock={} requires_service={:?}",
                ctx.video_state.session_id,
                prev_locked,
                locked_now,
                lock_status.can_unlock,
                lock_status.requires_service
            ),
        );
        send_control_msg(
            ctx.ctrl_tx,
            &DirectControlMsg::ScreenLockState {
                locked: locked_now,
                can_unlock: lock_status.can_unlock,
                requires_service: lock_status.requires_service,
                remaining_attempts: Some(
                    ctx.state
                        .screen_lock
                        .remaining_attempts(&ctx.video_state.peer_ip),
                ),
            },
        );
    }
    if just_unlocked
        && ctx.video_state.can_control
        && ctx.video_state.wants_virtual_display.load(Ordering::Acquire)
        && !ctx.video_state.user_selected_display.load(Ordering::Acquire)
    {
        if let Some(disp_tx) = ctx.display_tx {
            let _ = disp_tx.send(DisplayTask::ReconcileViewport);
        }
    }

    if ctx.can_poll_auth_dialog {
        poll_and_send_auth_dialog(AuthDialogPollReq {
            state: ctx.state,
            tracker: &tracker.auth_dialog_tracker,
            ctrl_tx: ctx.ctrl_tx,
            term_state: ctx.term_state,
            displays_override: Some(fresh_displays.clone()),
            screen_locked: locked_now,
            session_eligible: true,
        })
        .await;
    }

    let current_virtual_ids: Vec<String> = virtual_status
        .displays
        .iter()
        .map(|d| d.id.clone())
        .collect();
    if current_virtual_ids != tracker.last_virtual_ids {
        tracker.last_virtual_ids = current_virtual_ids;
        ctx.state.emit_event(HostRuntimeEvent::VirtualDisplayChanged {
            status: virtual_status,
        });
    }

    // Skip reconciling session active_display_id if SelectDisplay/VirtualDisplay ran concurrently.
    if ctx
        .video_state
        .display_reconcile_epoch
        .load(Ordering::Acquire)
        != epoch_before
    {
        return;
    }

    let current_active = ctx
        .video_state
        .active_display_id
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let active_entry = fresh_displays.iter().find(|d| d.id == current_active);
    let user_selected = ctx.video_state.user_selected_display.load(Ordering::Acquire);
    let wants_virtual_display = ctx.video_state.wants_virtual_display.load(Ordering::Acquire);
    let snug_switched = ctx.video_state.snug_switched.load(Ordering::Acquire);
    let viewport_snap = ctx
        .video_state
        .controller_viewport
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let snug_now = if ctx.state.fake_snug_companion
        || fresh_displays.iter().any(is_snug_display)
    {
        true
    } else {
        let displays_for_snug = fresh_displays.clone();
        let fake_snug = ctx.state.fake_snug_companion;
        tokio::task::spawn_blocking(move || {
            detect_snug_companion_with_override(&displays_for_snug, fake_snug)
        })
        .await
        .unwrap_or(false)
    };
    let now = Instant::now();
    let session_vd_id = ctx
        .state
        .virtual_display
        .session_display_id(&ctx.video_state.session_id);
    let decision = resolve_poll_display_reconcile(&PollDisplayReconcileInput {
        displays: &fresh_displays,
        current_active: &current_active,
        can_control: ctx.video_state.can_control,
        user_selected,
        wants_virtual_display,
        snug_switched,
        locked_now,
        defer_virtual_on_lock: ctx.defer_virtual_on_lock,
        privacy_curtain_active: ctx.state.privacy_curtain().is_active(),
        snug_now,
        session_virtual_display_id: session_vd_id.as_deref(),
        session_elapsed: now.saturating_duration_since(ctx.video_state.session_started_at),
        unlocked_attach_until: tracker.unlocked_attach_until,
        now,
        fake_capture: ctx.state.fake_capture,
        viewport: viewport_snap.as_ref(),
    });
    let next_active = decision.next_active;
    let next_is_virtual = fresh_displays.iter().any(|d| {
        d.id == next_active && (d.is_virtual == Some(true) || is_snug_display(d))
    });
    let active_changed = next_active != current_active;

    if active_changed && ctx.video_state.can_control && !locked_now {
        if active_entry.is_none()
            && ctx.video_state.active_is_virtual.load(Ordering::Acquire)
            && !next_is_virtual
            && !ctx.state.any_other_session_on_virtual_display(
                &ctx.video_state.session_id,
                &fresh_displays,
            )
        {
            let st_rest = ctx.state.clone();
            let d_rest = fresh_displays.clone();
            let target_rest = next_active.clone();
            if let Err(err) = tokio::task::spawn_blocking(move || {
                st_rest
                    .window_restore
                    .evacuate_and_restore_preserving_baseline(&d_rest, Some(&target_rest));
            })
            .await
            {
                eprintln!("[iwr-host] window restore task failed: {err}");
            }
        } else if decision.auto_switched_to_snug
            && !ctx.video_state.active_is_virtual.load(Ordering::Acquire)
        {
            let st_obs = ctx.state.clone();
            let d_obs = fresh_displays.clone();
            if let Err(err) = tokio::task::spawn_blocking(move || {
                st_obs.window_restore.observe_physical_windows(&d_obs);
            })
            .await
            {
                eprintln!("[iwr-host] observe physical windows task failed: {err}");
            }
        }
        if ctx
            .video_state
            .display_reconcile_epoch
            .load(Ordering::Acquire)
            != epoch_before
        {
            return;
        }
    }

    let host_info_pre = if ctx.video_state.last_snug_companion.load(Ordering::Acquire) != snug_now {
        let q = ctx
            .video_state
            .quality
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let share_on = ctx.state.is_share_audio_enabled();
        let mut eff_perms = ctx.video_state.permissions;
        eff_perms.audio = !matches!(
            ctx.video_state.session_mode,
            SessionMode::File | SessionMode::Terminal
        ) && eff_perms.audio
            && share_on;
        let audio_active =
            ctx.video_state.audio_enabled.load(Ordering::Acquire) && eff_perms.audio;
        Some(
            build_host_info_payload_async(
                ctx.state,
                fresh_displays.clone(),
                next_active.clone(),
                eff_perms,
                q,
                Some(lock_status),
                audio_active,
            )
            .await,
        )
    } else {
        None
    };

    {
        let _commit_guard = ctx
            .video_state
            .display_commit_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if ctx
            .video_state
            .display_reconcile_epoch
            .load(Ordering::Acquire)
            != epoch_before
        {
            return;
        }

        if decision.auto_switched_to_snug {
            ctx.video_state.snug_switched.store(true, Ordering::Release);
        } else if decision.reset_snug_switched {
            ctx.video_state
                .snug_switched
                .store(false, Ordering::Release);
        }

        let prev_snug = ctx
            .video_state
            .last_snug_companion
            .swap(snug_now, Ordering::AcqRel);
        if prev_snug != snug_now {
            if let Some(host_info) = host_info_pre {
                send_control_msg(ctx.ctrl_tx, &DirectControlMsg::HostInfo(host_info));
            }
        }

        let advertised_displays = ctx.state.advertised_displays(&fresh_displays);
        let displays_changed = {
            let mut announced = ctx
                .video_state
                .last_announced_displays
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if *announced != advertised_displays {
                *announced = advertised_displays.clone();
                true
            } else {
                false
            }
        };

        if active_changed {
            ctx.video_state
                .active_is_virtual
                .store(next_is_virtual, Ordering::Release);
            *ctx.video_state
                .active_display_id
                .write()
                .unwrap_or_else(|e| e.into_inner()) = next_active.clone();
        }

        if displays_changed || active_changed {
            ctx.state.set_session_active_display(
                &ctx.video_state.session_id,
                next_active.clone(),
            );
            ctx.state.sync_snug_observation();
            ctx.video_state.force_refresh.store(true, Ordering::Release);
            ctx.video_state.wake_notify.notify_waiters();
            send_control_msg(
                ctx.ctrl_tx,
                &DirectControlMsg::DisplayChanged {
                    displays: advertised_displays,
                    active_display_id: next_active,
                },
            );
        }
    }
}

/// Returns true when the video loop should prefer H.264 over Tiled JPEG/PNG.
///
/// `CodecPreference::Auto` automatically enables H.264 whenever the controller
/// advertises WebCodecs H.264 capability and the host is running real capture
/// (probing the native hardware H.264 encoder and gracefully falling back to
/// `VIDEO_CODEC_TILED` if hardware init is unavailable). Synthetic `--fake-capture`
/// sessions only use the uncompressed `I_PCM` test encoder when `CodecPreference::H264`
/// is explicitly requested.
pub(crate) const fn should_prefer_h264(
    client_supports_h264: bool,
    codec: CodecPreference,
    allow_auto_hardware_h264: bool,
) -> bool {
    if !client_supports_h264 {
        return false;
    }
    match codec {
        CodecPreference::H264 => true,
        CodecPreference::Auto => allow_auto_hardware_h264,
        _ => false,
    }
}

/// Bound host FPS when `VIDEO_CODEC_TILED` / JPEG fallback is active on high-res or mobile clients
/// so tiled fallback cannot snowball into GPU `createImageBitmap` saturation.
pub(crate) fn effective_tiled_fps_cap(
    client_platform: Platform,
    frame_pixels: u64,
    requested_fps: u32,
) -> u32 {
    let cap = if matches!(client_platform, Platform::Ios | Platform::Android) {
        if frame_pixels >= 2_000_000 {
            30
        } else {
            45
        }
    } else if frame_pixels >= 3_000_000 {
        60
    } else {
        return requested_fps;
    };
    requested_fps.min(cap)
}

/// Bound per-rect horizontal JPEG/PNG strip fan-out when `VIDEO_CODEC_TILED` is active so
/// mobile / high-res clients are never hit with 16+ concurrent `createImageBitmap` calls per frame.
pub(crate) fn effective_tiled_max_strips(
    client_platform: Platform,
    frame_pixels: u64,
) -> Option<usize> {
    if matches!(client_platform, Platform::Ios | Platform::Android) {
        Some(4)
    } else if frame_pixels >= 3_000_000 {
        Some(8)
    } else {
        None
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_video_loop(
    video_state: Arc<SessionVideoState>,
    state: Arc<SharedHostState>,
    ctrl_tx: mpsc::UnboundedSender<CtrlOutboundItem>,
    video_tx: mpsc::UnboundedSender<Vec<u8>>,
    stop_rx: watch::Receiver<bool>,
    initial_lock_status: ScreenLockStatus,
    term_state: SessionTerminalState,
    file_state: Arc<Mutex<SessionFileState>>,
    active_downloads: Arc<Mutex<HashMap<String, DownloadFlowState>>>,
    display_tx: mpsc::UnboundedSender<DisplayTask>,
) {
    const DISPLAY_POLL_INTERVAL: Duration = Duration::from_millis(500);
    const SECURE_DESKTOP_ERR_THRESHOLD: u32 = 16;
    const SECURE_DESKTOP_MIN_ELAPSED: Duration = Duration::from_millis(650);
    const SECURE_DESKTOP_NOTICE_COOLDOWN: Duration = Duration::from_secs(15);
    const CAPTURE_WAKE_COOLDOWN: Duration = Duration::from_secs(3);

    fn video_stats_enabled() -> bool {
        static ENABLED: OnceLock<bool> = OnceLock::new();
        *ENABLED.get_or_init(|| {
            std::env::var("IWR_VIDEO_STATS")
                .map(|v| v.trim() == "1")
                .unwrap_or(false)
        })
    }

    fn scale_crop_to_frame(
        crop: VirtualViewportCrop,
        native_w: u32,
        native_h: u32,
        frame_w: u32,
        frame_h: u32,
    ) -> VirtualViewportCrop {
        if native_w == 0
            || native_h == 0
            || (native_w == frame_w && native_h == frame_h)
        {
            return crop;
        }
        let scale_even = |val: u32, num: u32, den: u32| -> u32 {
            (((u64::from(val) * u64::from(num) + u64::from(den) / 2) / u64::from(den)) as u32) & !1
        };
        let ox = scale_even(crop.offset_x, frame_w, native_w).min(frame_w.saturating_sub(2));
        let oy = scale_even(crop.offset_y, frame_h, native_h).min(frame_h.saturating_sub(2));
        let w = scale_even(crop.width, frame_w, native_w)
            .max(2)
            .min(frame_w.saturating_sub(ox).max(1));
        let h = scale_even(crop.height, frame_h, native_h)
            .max(2)
            .min(frame_h.saturating_sub(oy).max(1));
        VirtualViewportCrop {
            offset_x: ox,
            offset_y: oy,
            width: w,
            height: h,
        }
    }

    struct VideoStatsWindow {
        window_start: Instant,
        frames_sent: u64,
        bytes_sent: u64,
        capture_new: u64,
        capture_unchanged: u64,
        encode_us_sum: u64,
        encode_count: u64,
        tasks_sum: u64,
        settle_frames: u64,
    }

    impl VideoStatsWindow {
        fn new() -> Self {
            Self {
                window_start: Instant::now(),
                frames_sent: 0,
                bytes_sent: 0,
                capture_new: 0,
                capture_unchanged: 0,
                encode_us_sum: 0,
                encode_count: 0,
                tasks_sum: 0,
                settle_frames: 0,
            }
        }

        fn maybe_flush(
            &mut self,
            video_state: &SessionVideoState,
            abr_scale: u16,
            abr_fps: u32,
            abr_q: Option<u8>,
        ) {
            let elapsed = self.window_start.elapsed();
            if elapsed < Duration::from_secs(1) {
                return;
            }
            let secs = elapsed.as_secs_f64().max(0.001);
            let fps_sent = (self.frames_sent as f64) / secs;
            let bytes_per_s = (self.bytes_sent as f64) / secs;
            let encode_ms_avg = if self.encode_count > 0 {
                (self.encode_us_sum as f64) / (self.encode_count as f64) / 1000.0
            } else {
                0.0
            };
            let tasks_avg = if self.encode_count > 0 {
                (self.tasks_sum as f64) / (self.encode_count as f64)
            } else {
                0.0
            };
            let inflight = video_state.inflight_motion.load(Ordering::Relaxed);
            let (min_rtt, srtt) = {
                let abr = video_state.abr.lock().unwrap_or_else(|e| e.into_inner());
                (abr.min_rtt_ms(), abr.srtt_ms())
            };
            let abr_q_str = abr_q.map_or_else(|| "none".to_string(), |q| q.to_string());
            let min_rtt_str = min_rtt.map_or_else(|| "-".to_string(), |v| v.to_string());
            let srtt_str = srtt.map_or_else(|| "-".to_string(), |v| format!("{v:.1}"));
            eprintln!(
                "[iwr-video] fps_sent={fps_sent:.1} bytes_per_s={bytes_per_s:.0} capture_new={} capture_unchanged={} encode_ms_avg={encode_ms_avg:.2} tasks_avg={tasks_avg:.1} inflight={inflight} abr_scale={abr_scale} abr_fps={abr_fps} abr_q={abr_q_str} min_rtt={min_rtt_str} srtt={srtt_str} settle_frames={}",
                self.capture_new, self.capture_unchanged, self.settle_frames
            );
            *self = Self::new();
        }
    }

    struct CapturedFrameJob {
        raw_frame: Option<RawRgbaFrame>,
        native_frame: Option<NativePixelFrame>,
        display_id: String,
        quality: QualitySettings,
        force: bool,
        recovered_from_capture_err: bool,
        use_tiled: bool,
        use_h264: bool,
        allow_lossless_settle: bool,
        max_jpeg_quality: Option<u8>,
        abr_scale: u16,
        abr_fps: u32,
    }

    let (free_tx, mut free_rx) = mpsc::channel::<RawRgbaFrame>(3);
    let _ = free_tx.send(RawRgbaFrame::default()).await;
    let _ = free_tx.send(RawRgbaFrame::default()).await;
    let _ = free_tx.send(RawRgbaFrame::default()).await;
    let (job_tx, mut job_rx) = mpsc::channel::<CapturedFrameJob>(1);
    let (loop_stop_tx, loop_stop_rx) = watch::channel(false);
    let h264_hw_unavailable = Arc::new(AtomicBool::new(false));

    let video_state_poll = video_state.clone();
    let state_poll = state.clone();
    let ctrl_tx_poll = ctrl_tx.clone();
    let display_tx_poll = display_tx.clone();
    let video_tx_poll = video_tx.clone();
    let mut stop_rx_poll = stop_rx.clone();
    let mut loop_stop_rx_poll = loop_stop_rx.clone();
    let mut shutdown_rx_poll = state.subscribe_shutdown();
    let term_state_poll = term_state.clone();
    let file_state_poll = file_state.clone();
    let active_downloads_poll = active_downloads.clone();

    let display_poll_task = async move {
        let can_poll_auth_dialog =
            video_state_poll.can_control || video_state_poll.can_terminal;
        let auth_dialog_tracker = Arc::new(Mutex::new(SessionAuthDialogTracker::default()));
        if can_poll_auth_dialog && !initial_lock_status.locked {
            poll_and_send_auth_dialog(AuthDialogPollReq {
                state: &state_poll,
                tracker: &auth_dialog_tracker,
                ctrl_tx: &ctrl_tx_poll,
                term_state: &term_state_poll,
                displays_override: None,
                screen_locked: false,
                session_eligible: true,
            })
            .await;
        }
        let last_virtual_ids: Vec<String> = {
            let st = state_poll.clone();
            tokio::task::spawn_blocking(move || {
                st.virtual_display_status()
                    .displays
                    .into_iter()
                    .map(|d| d.id)
                    .collect()
            })
            .await
            .unwrap_or_default()
        };
        let mut tracker = DisplayPollLoopTracker {
            prev_poll_locked: initial_lock_status.locked,
            unlocked_attach_until: None,
            last_can_unlock: initial_lock_status.can_unlock,
            last_requires_service: initial_lock_status.requires_service,
            last_virtual_ids,
            auth_dialog_tracker,
        };
        let poll_ctx = DisplayPollSessionCtx {
            state: &state_poll,
            video_state: &video_state_poll,
            ctrl_tx: &ctrl_tx_poll,
            display_tx: Some(&display_tx_poll),
            term_state: &term_state_poll,
            file_state: &file_state_poll,
            active_downloads: &active_downloads_poll,
            can_poll_auth_dialog,
            defer_virtual_on_lock: cfg!(windows) && !state_poll.fake_capture,
        };
        let mut poll_tick = tokio::time::interval_at(
            tokio::time::Instant::now() + DISPLAY_POLL_INTERVAL,
            DISPLAY_POLL_INTERVAL,
        );
        poll_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        loop {
            if ctrl_tx_poll.is_closed()
                || video_tx_poll.is_closed()
                || *stop_rx_poll.borrow()
                || *loop_stop_rx_poll.borrow()
                || state_poll.is_shutting_down()
            {
                break;
            }

            tokio::select! {
                _ = wait_watch_true(&mut stop_rx_poll) => break,
                _ = wait_watch_true(&mut loop_stop_rx_poll) => break,
                _ = wait_watch_true(&mut shutdown_rx_poll) => break,
                _ = video_state_poll.auth_dialog_wake.notified(), if can_poll_auth_dialog => {
                    let locked = video_state_poll.screen_locked.load(Ordering::Acquire);
                    poll_and_send_auth_dialog(AuthDialogPollReq {
                        state: &state_poll,
                        tracker: &tracker.auth_dialog_tracker,
                        ctrl_tx: &ctrl_tx_poll,
                        term_state: &term_state_poll,
                        displays_override: None,
                        screen_locked: locked,
                        session_eligible: true,
                    })
                    .await;
                    continue;
                }
                _ = poll_tick.tick() => {}
            }

            if ctrl_tx_poll.is_closed()
                || video_tx_poll.is_closed()
                || *stop_rx_poll.borrow()
                || *loop_stop_rx_poll.borrow()
                || state_poll.is_shutting_down()
            {
                break;
            }

            run_display_poll_tick(&poll_ctx, &mut tracker).await;
        }
    };

    let video_state_cap = video_state.clone();
    let state_cap = state.clone();
    let ctrl_tx_cap = ctrl_tx.clone();
    let video_tx_cap = video_tx.clone();
    let mut stop_rx_cap = stop_rx.clone();
    let mut shutdown_rx_cap = state.subscribe_shutdown();
    let free_tx_cap = free_tx.clone();
    let loop_stop_tx_cap = loop_stop_tx.clone();
    let h264_hw_unavailable_cap = Arc::clone(&h264_hw_unavailable);

    let capture_producer = async move {
        let mut consec_secure_errors: u32 = 0;
        let mut first_secure_error_at: Option<Instant> = None;
        let mut in_secure_desktop = false;
        let mut last_secure_desktop_notice: Option<Instant> = None;
        let mut last_capture_wake_at: Option<Instant> = None;
        let mut screen_perm_warned = false;
        let mut last_cursor_shape: Option<RemoteCursorShape> = None;
        let mut next_deadline = tokio::time::Instant::now();
        let mut last_capture_seq: u64 = 0;
        let mut last_capture_display_id = String::new();
        let mut last_scale_permille: u16 = 1000;

        loop {
            if ctrl_tx_cap.is_closed()
                || video_tx_cap.is_closed()
                || *stop_rx_cap.borrow()
                || state_cap.is_shutting_down()
            {
                break;
            }

            // Race-free flow-control window check using .enable() + re-check.
            loop {
                if ctrl_tx_cap.is_closed()
                    || video_tx_cap.is_closed()
                    || *stop_rx_cap.borrow()
                    || state_cap.is_shutting_down()
                {
                    let _ = loop_stop_tx_cap.send(true);
                    return;
                }
                let max_inflight = video_state_cap
                    .max_inflight
                    .load(Ordering::Acquire)
                    .clamp(2, 8);
                if video_state_cap.inflight_motion.load(Ordering::Acquire) < max_inflight {
                    break;
                }
                let notified = video_state_cap.wake_notify.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                let max_recheck = video_state_cap
                    .max_inflight
                    .load(Ordering::Acquire)
                    .clamp(2, 8);
                if video_state_cap.inflight_motion.load(Ordering::Acquire) < max_recheck {
                    break;
                }
                let sent_recheck = video_state_cap.sent_frame_seq.load(Ordering::Acquire);
                let acked_recheck = video_state_cap.acked_frame_seq.load(Ordering::Acquire);
                video_state_cap
                    .abr
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .on_window_stall(sent_recheck, acked_recheck, Instant::now());
                tokio::select! {
                    _ = wait_watch_true(&mut stop_rx_cap) => {
                        let _ = loop_stop_tx_cap.send(true);
                        return;
                    }
                    _ = wait_watch_true(&mut shutdown_rx_cap) => {
                        let _ = loop_stop_tx_cap.send(true);
                        return;
                    }
                    _ = &mut notified => {}
                    _ = tokio::time::sleep(Duration::from_millis(120)) => {}
                }
            }

            // Monotonic deadline pacer (ABR-scaled from preset ceiling, bounded for tiled fallback).
            let quality_for_pace = video_state_cap
                .quality
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            let user_settle_for_pace = video_state_cap.lossless_settle.load(Ordering::Acquire);
            let h264_active_for_pace = should_prefer_h264(
                video_state_cap.h264_codec.load(Ordering::Acquire),
                quality_for_pace.codec,
                !state_cap.fake_capture,
            ) && !h264_hw_unavailable_cap.load(Ordering::Acquire);
            let base_ceiling_fps = target_fps_for_settings(&quality_for_pace);
            let pace_ceiling_fps = if h264_active_for_pace {
                base_ceiling_fps
            } else {
                effective_tiled_fps_cap(
                    video_state_cap.client_platform,
                    video_state_cap.last_frame_pixels.load(Ordering::Acquire),
                    base_ceiling_fps,
                )
            };
            let fps = video_state_cap
                .abr
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .decide(
                    pace_ceiling_fps,
                    streaming_jpeg_quality(&quality_for_pace),
                    user_settle_for_pace,
                )
                .target_fps;
            let frame_interval = Duration::from_nanos(1_000_000_000 / u64::from(fps.max(1)));

            loop {
                if video_state_cap.force_refresh.load(Ordering::Acquire) {
                    break;
                }
                let now = tokio::time::Instant::now();
                if now >= next_deadline {
                    break;
                }
                let notified = video_state_cap.wake_notify.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                if video_state_cap.force_refresh.load(Ordering::Acquire) {
                    break;
                }
                tokio::select! {
                    _ = wait_watch_true(&mut stop_rx_cap) => {
                        let _ = loop_stop_tx_cap.send(true);
                        return;
                    }
                    _ = wait_watch_true(&mut shutdown_rx_cap) => {
                        let _ = loop_stop_tx_cap.send(true);
                        return;
                    }
                    _ = &mut notified => {
                        if video_state_cap.force_refresh.load(Ordering::Acquire) {
                            break;
                        }
                    }
                    _ = tokio::time::sleep_until(next_deadline) => break,
                }
            }

            let tick_now = tokio::time::Instant::now();
            if tick_now < next_deadline
                || tick_now > next_deadline + frame_interval.saturating_mul(2)
            {
                next_deadline = tick_now + frame_interval;
            } else {
                next_deadline = (next_deadline + frame_interval).max(tick_now);
            }

            let mut raw_frame = tokio::select! {
                _ = wait_watch_true(&mut stop_rx_cap) => break,
                _ = wait_watch_true(&mut shutdown_rx_cap) => break,
                buf = free_rx.recv() => match buf {
                    Some(b) => b,
                    None => break,
                }
            };

            let display_id = video_state_cap
                .active_display_id
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            let quality = video_state_cap
                .quality
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            state_cap
                .capture
                .set_target_fps(target_fps_for_settings(&quality));
            let force = video_state_cap.force_refresh.swap(false, Ordering::AcqRel);
            let use_tiled = video_state_cap.tiled_codec.load(Ordering::Acquire);
            let use_h264 = video_state_cap.h264_codec.load(Ordering::Acquire);
            let allow_lossless_settle = video_state_cap.lossless_settle.load(Ordering::Acquire);
            let scale_permille = video_state_cap
                .output_scale_permille
                .load(Ordering::Acquire)
                .clamp(250, 1000);
            if display_id != last_capture_display_id || scale_permille != last_scale_permille {
                last_capture_seq = 0;
                last_capture_display_id = display_id.clone();
                last_scale_permille = scale_permille;
            }
            let cursor_sync = video_state_cap.cursor_shape_enabled.load(Ordering::Acquire)
                && video_state_cap.session_mode == SessionMode::Control
                && video_state_cap.can_control;
            if !cursor_sync {
                last_cursor_shape = None;
            }
            let include_cursor = !cursor_sync;

            let st_for_cap = state_cap.clone();
            let disp_for_cap = display_id.clone();
            let mut cap_seq = last_capture_seq;
            let prefer_native = !state_cap.fake_capture
                && should_prefer_h264(use_h264, quality.codec, true)
                && !h264_hw_unavailable_cap.load(Ordering::Acquire);
            let cap_res = tokio::task::spawn_blocking(move || {
                let mut native_out: Option<NativePixelFrame> = None;
                let mut handled_native = false;
                let mut res: Result<CaptureFrameStatus, String> = Ok(CaptureFrameStatus::Unchanged);
                let mut captured_active = false;

                if prefer_native
                    && st_for_cap
                        .virtual_display
                        .crop_for_display(&disp_for_cap)
                        .is_none()
                {
                    match st_for_cap.capture.capture_native_if_changed_scaled(
                        &disp_for_cap,
                        include_cursor,
                        scale_permille,
                        &mut cap_seq,
                    ) {
                        Ok(NativeCaptureOutcome::Captured(nf)) => {
                            native_out = Some(nf);
                            res = Ok(CaptureFrameStatus::Captured);
                            handled_native = true;
                        }
                        Ok(NativeCaptureOutcome::Unchanged) => {
                            res = Ok(CaptureFrameStatus::Unchanged);
                            handled_native = true;
                        }
                        Ok(NativeCaptureOutcome::Unsupported) => {}
                        Err(err) => {
                            cap_seq = 0;
                            res = Err(err);
                            handled_native = true;
                        }
                    }
                }

                if !handled_native {
                    let (rgba_res, active) = match st_for_cap.capture.capture_rgba_if_changed_scaled(
                        &disp_for_cap,
                        include_cursor,
                        scale_permille,
                        &mut cap_seq,
                        &mut raw_frame,
                    ) {
                        Ok(status) => (Ok(status), true),
                        Err(err) => {
                            cap_seq = 0;
                            if disp_for_cap != "primary" {
                                let fresh = st_for_cap.refresh_displays_blocking();
                                let gone = !fresh.iter().any(|d| d.id == disp_for_cap);
                                if gone && !st_for_cap.privacy_curtain().is_active() {
                                    (
                                        st_for_cap.capture.capture_rgba_if_changed_scaled(
                                            "primary",
                                            include_cursor,
                                            scale_permille,
                                            &mut cap_seq,
                                            &mut raw_frame,
                                        ),
                                        false,
                                    )
                                } else {
                                    (Err(err), false)
                                }
                            } else {
                                (Err(err), false)
                            }
                        }
                    };
                    res = rgba_res;
                    captured_active = active;
                }
                if !handled_native
                    && matches!(res, Ok(CaptureFrameStatus::Captured))
                    && captured_active
                {
                    if let Some(crop) = st_for_cap.virtual_display.crop_for_display(&disp_for_cap) {
                        let scaled_crop = if let Some(d) = st_for_cap
                            .cached_displays()
                            .into_iter()
                            .find(|d| d.id == disp_for_cap)
                        {
                            scale_crop_to_frame(
                                crop,
                                d.width,
                                d.height,
                                raw_frame.width,
                                raw_frame.height,
                            )
                        } else {
                            crop
                        };
                        if let Err(err) = crop_rgba_frame(&mut raw_frame, scaled_crop) {
                            res = Err(err);
                        }
                    }
                }
                let shape = if cursor_sync && res.is_ok() {
                    Some(st_for_cap.capture.query_cursor_shape())
                } else {
                    None
                };
                (raw_frame, native_out, cap_seq, res, shape)
            })
            .await;

            let (raw_frame, native_frame, shape) = match cap_res {
                Ok((rf, Some(nf), cap_seq, Ok(CaptureFrameStatus::Captured), shape)) => {
                    last_capture_seq = cap_seq;
                    let _ = free_tx_cap.try_send(rf);
                    screen_perm_warned = false;
                    video_state_cap
                        .last_capture_err_ms
                        .store(0, Ordering::Release);
                    (None, Some(nf), shape)
                }
                Ok((rf, None, cap_seq, Ok(CaptureFrameStatus::Captured), shape)) => {
                    last_capture_seq = cap_seq;
                    screen_perm_warned = false;
                    video_state_cap
                        .last_capture_err_ms
                        .store(0, Ordering::Release);
                    (Some(rf), None, shape)
                }
                Ok((rf, _, cap_seq, Ok(CaptureFrameStatus::Unchanged), shape)) => {
                    last_capture_seq = cap_seq;
                    let _ = free_tx_cap.try_send(rf);
                    screen_perm_warned = false;
                    video_state_cap
                        .last_capture_err_ms
                        .store(0, Ordering::Release);
                    (None, None, shape)
                }
                Ok((mut rf, _, _, Err(err), _)) => {
                    last_capture_seq = 0;
                    if err == "macos_screen_permission_denied" {
                        let _ = free_tx_cap.try_send(rf);
                        if !screen_perm_warned {
                            screen_perm_warned = true;
                            send_control_msg(
                                &ctrl_tx_cap,
                                &DirectControlMsg::Notice {
                                    level: NoticeLevel::Warn,
                                    code: "macos_permission_screen".to_string(),
                                    text: "远端 Mac 尚未授予「屏幕录制」权限（若刚更新过应用，请在 Mac 端 iwRemote 主界面点击「重置并重新授权」）".to_string(),
                                },
                            );
                        }
                        tokio::select! {
                            _ = wait_watch_true(&mut stop_rx_cap) => break,
                            _ = wait_watch_true(&mut shutdown_rx_cap) => break,
                            _ = tokio::time::sleep(Duration::from_millis(500)) => continue,
                        }
                    }
                    video_state_cap
                        .last_capture_err_ms
                        .store(now_epoch_ms(), Ordering::Release);
                    if cfg!(target_os = "macos") || !is_transient_secure_desktop_error(&err) {
                        let _ = free_tx_cap.try_send(rf);
                        if cfg!(target_os = "macos")
                            && last_capture_wake_at
                                .is_none_or(|t| t.elapsed() >= CAPTURE_WAKE_COOLDOWN)
                        {
                            last_capture_wake_at = Some(Instant::now());
                            let st_wake = state_cap.clone();
                            tokio::task::spawn_blocking(move || {
                                st_wake.wake_display();
                            });
                        }
                    } else {
                        if consec_secure_errors == 0 {
                            first_secure_error_at = Some(Instant::now());
                        }
                        if last_capture_wake_at
                            .is_none_or(|t| t.elapsed() >= CAPTURE_WAKE_COOLDOWN)
                        {
                            last_capture_wake_at = Some(Instant::now());
                            let st_wake = state_cap.clone();
                            tokio::task::spawn_blocking(move || {
                                st_wake.wake_display();
                            });
                        }
                        consec_secure_errors = consec_secure_errors.saturating_add(1);
                        let peer_has_frame =
                            video_state_cap.sent_frame_seq.load(Ordering::Acquire) > 0;
                        if consec_secure_errors == 1 && !peer_has_frame {
                            iwr_capture::render_standby_rgba_into(1280, 720, &mut rf);
                            let abr_fps = target_fps_for_settings(&quality);
                            if let Err(tokio::sync::mpsc::error::TrySendError::Full(job)) = job_tx
                                .try_send(CapturedFrameJob {
                                    raw_frame: Some(rf),
                                    native_frame: None,
                                    display_id,
                                    quality,
                                    force: true,
                                    recovered_from_capture_err: false,
                                    use_tiled,
                                    use_h264,
                                    allow_lossless_settle: false,
                                    max_jpeg_quality: None,
                                    abr_scale: 1000,
                                    abr_fps,
                                })
                            {
                                if let Some(raw_frame) = job.raw_frame {
                                    let _ = free_tx_cap.try_send(raw_frame);
                                }
                            }
                        } else {
                            let _ = free_tx_cap.try_send(rf);
                        }
                        let sustained = consec_secure_errors >= SECURE_DESKTOP_ERR_THRESHOLD
                            && first_secure_error_at
                                .is_some_and(|t| t.elapsed() >= SECURE_DESKTOP_MIN_ELAPSED);
                        let should_probe = sustained
                            && (!in_secure_desktop
                                || last_secure_desktop_notice
                                    .is_none_or(|t| t.elapsed() >= SECURE_DESKTOP_NOTICE_COOLDOWN));
                        if should_probe {
                            let st_probe = state_cap.clone();
                            let unreadable = tokio::task::spawn_blocking(move || {
                                st_probe.screen_lock.is_secure_desktop_unreadable()
                            })
                            .await
                            .unwrap_or(false);
                            if unreadable {
                                in_secure_desktop = true;
                                if last_secure_desktop_notice
                                    .is_none_or(|t| t.elapsed() >= SECURE_DESKTOP_NOTICE_COOLDOWN)
                                {
                                    last_secure_desktop_notice = Some(Instant::now());
                                    send_control_msg(
                                        &ctrl_tx_cap,
                                        &DirectControlMsg::Notice {
                                            level: NoticeLevel::Warn,
                                            code: "secure_desktop".to_string(),
                                            text: "远端处于安全桌面（UAC 弹窗或锁屏），暂时无法捕获画面"
                                                .to_string(),
                                        },
                                    );
                                }
                            }
                        }
                    }
                    tokio::select! {
                        _ = wait_watch_true(&mut stop_rx_cap) => break,
                        _ = wait_watch_true(&mut shutdown_rx_cap) => break,
                        _ = tokio::time::sleep(Duration::from_millis(50)) => continue,
                    }
                }
                Err(_) => {
                    last_capture_seq = 0;
                    let _ = free_tx_cap.try_send(RawRgbaFrame::default());
                    tokio::select! {
                        _ = wait_watch_true(&mut stop_rx_cap) => break,
                        _ = wait_watch_true(&mut shutdown_rx_cap) => break,
                        _ = tokio::time::sleep(Duration::from_millis(50)) => continue,
                    }
                }
            };

            let recovered_from_capture_err =
                in_secure_desktop || consec_secure_errors >= SECURE_DESKTOP_ERR_THRESHOLD;
            consec_secure_errors = 0;
            first_secure_error_at = None;
            if in_secure_desktop {
                in_secure_desktop = false;
                last_secure_desktop_notice = None;
                send_control_msg(
                    &ctrl_tx_cap,
                    &DirectControlMsg::Notice {
                        level: NoticeLevel::Info,
                        code: "secure_desktop_cleared".to_string(),
                        text: String::new(),
                    },
                );
            }

            if let Some(shape) = shape {
                if last_cursor_shape != Some(shape) {
                    last_cursor_shape = Some(shape);
                    send_control_msg(&ctrl_tx_cap, &DirectControlMsg::CursorShape { shape });
                }
            }

            let h264_active_for_job =
                should_prefer_h264(use_h264, quality.codec, !state_cap.fake_capture)
                    && !h264_hw_unavailable_cap.load(Ordering::Acquire);
            let job_pixels = native_frame
                .as_ref()
                .map(|nf| {
                    let (w, h) = nf.dims();
                    u64::from(w) * u64::from(h)
                })
                .or_else(|| raw_frame.as_ref().map(|rf| u64::from(rf.width) * u64::from(rf.height)))
                .unwrap_or_else(|| video_state_cap.last_frame_pixels.load(Ordering::Acquire));
            if job_pixels > 0 {
                video_state_cap
                    .last_frame_pixels
                    .store(job_pixels, Ordering::Release);
            }
            let job_ceiling_fps = if h264_active_for_job {
                target_fps_for_settings(&quality)
            } else {
                effective_tiled_fps_cap(
                    video_state_cap.client_platform,
                    job_pixels,
                    target_fps_for_settings(&quality),
                )
            };
            let abr_decision = video_state_cap
                .abr
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .decide(
                    job_ceiling_fps,
                    streaming_jpeg_quality(&quality),
                    allow_lossless_settle,
                );

            let job = CapturedFrameJob {
                raw_frame,
                native_frame,
                display_id,
                quality,
                force,
                recovered_from_capture_err,
                use_tiled,
                use_h264,
                allow_lossless_settle: abr_decision.allow_lossless_settle,
                max_jpeg_quality: abr_decision.max_jpeg_quality,
                abr_scale: abr_decision.scale_permille,
                abr_fps: abr_decision.target_fps,
            };

            tokio::select! {
                _ = wait_watch_true(&mut stop_rx_cap) => break,
                _ = wait_watch_true(&mut shutdown_rx_cap) => break,
                res = job_tx.send(job) => {
                    if res.is_err() {
                        break;
                    }
                }
            }
        }
        let _ = loop_stop_tx_cap.send(true);
    };

    let video_state_enc = video_state;
    let video_tx_enc = video_tx;
    let mut stop_rx_enc = stop_rx;
    let mut shutdown_rx_enc = state.subscribe_shutdown();
    let free_tx_enc = free_tx;
    let loop_stop_tx_enc = loop_stop_tx;
    let h264_hw_unavailable_enc = h264_hw_unavailable;

    let encode_consumer = async move {
        let mut tiled_encoder = Some(TiledStreamEncoder::new());
        let mut h264_driver = Some(H264SessionDriver::new(state.fake_capture));
        let mut prev_frame: Option<RawRgbaFrame> = None;
        let mut prev_native: Option<NativePixelFrame> = None;
        let mut pending_unsent_frame = false;
        let mut last_hash64: Option<u64> = None;
        let mut last_dims: Option<(u32, u32)> = None;
        let mut last_display_id: Option<String> = None;
        let mut last_sent_at: Option<Instant> = None;
        let mut was_tiled = false;
        let mut pending_force_keyframe = false;
        let mut last_logged_codec: Option<&'static str> = None;
        let mut last_logged_abr_scale: u16 = 1000;
        let mut last_stall_log_at: Option<Instant> = None;
        let stats_enabled = video_stats_enabled();
        let mut stats = VideoStatsWindow::new();

        loop {
            if video_tx_enc.is_closed() || *stop_rx_enc.borrow() || state.is_shutting_down() {
                break;
            }

            let job = tokio::select! {
                _ = wait_watch_true(&mut stop_rx_enc) => break,
                _ = wait_watch_true(&mut shutdown_rx_enc) => break,
                item = job_rx.recv() => match item {
                    Some(j) => j,
                    None => break,
                }
            };

            let has_new_pixels = if let Some(new_nf) = job.native_frame {
                prev_native = Some(new_nf);
                if let Some(old_rf) = prev_frame.take() {
                    let _ = free_tx_enc.try_send(old_rf);
                }
                true
            } else if let Some(new_rf) = job.raw_frame {
                prev_native = None;
                if let Some(old_rf) = prev_frame.replace(new_rf) {
                    let _ = free_tx_enc.try_send(old_rf);
                }
                true
            } else {
                false
            };
            if stats_enabled {
                if has_new_pixels {
                    stats.capture_new = stats.capture_new.saturating_add(1);
                } else {
                    stats.capture_unchanged = stats.capture_unchanged.saturating_add(1);
                }
            }

            let sent_now = video_state_enc.sent_frame_seq.load(Ordering::Acquire);
            let acked_now = video_state_enc.acked_frame_seq.load(Ordering::Acquire);
            let max_inflight = video_state_enc
                .max_inflight
                .load(Ordering::Acquire)
                .clamp(2, 8);
            let inflight_now = video_state_enc.inflight_motion.load(Ordering::Acquire);
            if job.abr_scale != last_logged_abr_scale {
                state.diag_log.log_event(
                    "abr_transition",
                    &format!(
                        "sid={} from_scale={} to_scale={} target_fps={} inflight={}",
                        video_state_enc.session_id,
                        last_logged_abr_scale,
                        job.abr_scale,
                        job.abr_fps,
                        inflight_now
                    ),
                );
                last_logged_abr_scale = job.abr_scale;
            }
            if inflight_now >= max_inflight {
                if last_stall_log_at
                    .is_none_or(|t| t.elapsed() >= Duration::from_secs(1))
                {
                    last_stall_log_at = Some(Instant::now());
                    state.diag_log.log_event(
                        "backpressure_stall",
                        &format!(
                            "sid={} inflight={} max_inflight={} sent_seq={} acked_seq={} scale={}",
                            video_state_enc.session_id,
                            inflight_now,
                            max_inflight,
                            sent_now,
                            acked_now,
                            job.abr_scale
                        ),
                    );
                }
                video_state_enc
                    .abr
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .on_window_stall(sent_now, acked_now, Instant::now());
                if job.force {
                    video_state_enc.force_refresh.store(true, Ordering::Release);
                }
                if job.recovered_from_capture_err {
                    pending_force_keyframe = true;
                }
                if has_new_pixels {
                    pending_unsent_frame = true;
                }
                if stats_enabled {
                    stats.maybe_flush(
                        &video_state_enc,
                        job.abr_scale,
                        job.abr_fps,
                        job.max_jpeg_quality,
                    );
                }
                continue;
            }

            let allow_settle_pass =
                job.allow_lossless_settle && inflight_now <= (max_inflight / 2);

            let wants_h264 =
                should_prefer_h264(job.use_h264, job.quality.codec, !state.fake_capture);
            let mut nf_for_encode = prev_native.take();
            let mut rf_for_encode = prev_frame.take();
            let Some(dims) = nf_for_encode
                .as_ref()
                .map(NativePixelFrame::dims)
                .or_else(|| rf_for_encode.as_ref().map(|rf| (rf.width, rf.height)))
            else {
                if stats_enabled {
                    stats.maybe_flush(
                        &video_state_enc,
                        job.abr_scale,
                        job.abr_fps,
                        job.max_jpeg_quality,
                    );
                }
                continue;
            };
            let mut h264_result = None;
            let mut h264_fell_back = false;

            if wants_h264 {
                if h264_driver
                    .as_ref()
                    .is_some_and(H264SessionDriver::is_unavailable)
                {
                    h264_hw_unavailable_enc.store(true, Ordering::Release);
                    h264_fell_back = true;
                } else {
                    if was_tiled {
                        if let Some(ref mut enc) = tiled_encoder {
                            enc.reset();
                        }
                        was_tiled = false;
                    }
                    let was_h264_active = h264_driver
                        .as_ref()
                        .is_some_and(H264SessionDriver::is_active);
                    let force_keyframe = job.force
                        || job.recovered_from_capture_err
                        || pending_force_keyframe
                        || !was_h264_active
                        || last_display_id.as_deref() != Some(job.display_id.as_str())
                        || last_dims != Some(dims);
                    let needs_full_encode =
                        has_new_pixels || pending_unsent_frame || force_keyframe;
                    let can_settle_only = nf_for_encode.is_none()
                        && allow_settle_pass
                        && h264_driver
                            .as_ref()
                            .is_some_and(H264SessionDriver::has_pending_lossless_settle);

                    if !needs_full_encode && !can_settle_only {
                        prev_native = nf_for_encode.take();
                        prev_frame = rf_for_encode.take();
                        h264_result = Some((None, None, false, 0u64, 0usize));
                    } else if nf_for_encode.is_some() {
                        if let (Some(mut drv), Some(nf_in)) =
                            (h264_driver.take(), nf_for_encode.take())
                        {
                            let req = H264StepRequest {
                                quality: job.quality.clone(),
                                abr_scale: job.abr_scale,
                                abr_fps: job.abr_fps,
                                force_keyframe,
                                needs_full_encode,
                                allow_lossless_settle: job.allow_lossless_settle,
                                allow_settle_pass,
                                use_tiled_settle: job.use_tiled,
                                measure_time: stats_enabled,
                            };
                            let step_res = tokio::task::spawn_blocking(move || {
                                let outcome = drv.encode_step_native(&nf_in, req, Instant::now());
                                (drv, nf_in, outcome)
                            })
                            .await;

                            let Ok((drv, nf_back, outcome)) = step_res else {
                                h264_driver = Some(H264SessionDriver::new(state.fake_capture));
                                continue;
                            };
                            if drv.is_unavailable() {
                                h264_hw_unavailable_enc.store(true, Ordering::Release);
                            }
                            h264_driver = Some(drv);
                            match outcome {
                                H264StepOutcome::Encoded { frame, encode_us } => {
                                    let h = frame.hash64;
                                    prev_native = Some(nf_back);
                                    pending_force_keyframe = false;
                                    pending_unsent_frame = false;
                                    h264_result = Some((Some(frame), Some(h), true, encode_us, 1));
                                }
                                H264StepOutcome::Idle => {
                                    prev_native = Some(nf_back);
                                    pending_force_keyframe = false;
                                    pending_unsent_frame = false;
                                    h264_result = Some((None, None, false, 0, 0));
                                }
                                H264StepOutcome::FallbackToTiled => {
                                    nf_for_encode = Some(nf_back);
                                    pending_force_keyframe = true;
                                    h264_fell_back = true;
                                }
                            }
                        }
                    } else if let (Some(mut drv), Some(rf_in)) =
                        (h264_driver.take(), rf_for_encode.take())
                    {
                        let req = H264StepRequest {
                            quality: job.quality.clone(),
                            abr_scale: job.abr_scale,
                            abr_fps: job.abr_fps,
                            force_keyframe,
                            needs_full_encode,
                            allow_lossless_settle: job.allow_lossless_settle,
                            allow_settle_pass,
                            use_tiled_settle: job.use_tiled,
                            measure_time: stats_enabled,
                        };
                        let step_res = tokio::task::spawn_blocking(move || {
                            let outcome = drv.encode_step(&rf_in, req, Instant::now());
                            (drv, rf_in, outcome)
                        })
                        .await;

                        let Ok((drv, rf_back, outcome)) = step_res else {
                            h264_driver = Some(H264SessionDriver::new(state.fake_capture));
                            continue;
                        };
                        if drv.is_unavailable() {
                            h264_hw_unavailable_enc.store(true, Ordering::Release);
                        }
                        h264_driver = Some(drv);
                        match outcome {
                            H264StepOutcome::Encoded { frame, encode_us } => {
                                let h = frame.hash64;
                                prev_frame = Some(rf_back);
                                pending_force_keyframe = false;
                                pending_unsent_frame = false;
                                h264_result = Some((Some(frame), Some(h), true, encode_us, 1));
                            }
                            H264StepOutcome::Idle => {
                                prev_frame = Some(rf_back);
                                pending_force_keyframe = false;
                                pending_unsent_frame = false;
                                h264_result = Some((None, None, false, 0, 0));
                            }
                            H264StepOutcome::FallbackToTiled => {
                                rf_for_encode = Some(rf_back);
                                pending_force_keyframe = true;
                                h264_fell_back = true;
                            }
                        }
                    }
                }
            } else if let Some(ref mut drv) = h264_driver {
                if drv.deactivate() {
                    pending_force_keyframe = true;
                }
            }

            if h264_result.is_none() && rf_for_encode.is_none() {
                if let Some(nf_fallback) = nf_for_encode.take() {
                    let mat_res = tokio::task::spawn_blocking(move || {
                        let mut rf = RawRgbaFrame::default();
                        nf_fallback.copy_to_rgba(&mut rf).map(|()| rf)
                    })
                    .await;
                    if let Ok(Ok(rf)) = mat_res {
                        rf_for_encode = Some(rf);
                    }
                }
            }

            let (encoded_opt, new_hash64_opt, ran_encode, encode_us, task_count) =
                if let Some(res) = h264_result {
                    res
                } else {
                    let Some(rf_owned) = rf_for_encode.take() else {
                        continue;
                    };
                    if job.use_tiled || h264_fell_back {
                let force_keyframe = job.force
                    || job.recovered_from_capture_err
                    || pending_force_keyframe
                    || !was_tiled
                    || last_display_id.as_deref() != Some(job.display_id.as_str())
                    || last_dims != Some(dims);
                let needs_full_encode = has_new_pixels || pending_unsent_frame || force_keyframe;
                let can_settle_only = allow_settle_pass
                    && tiled_encoder
                        .as_ref()
                        .is_some_and(TiledStreamEncoder::has_pending_lossless_settle);

                if !needs_full_encode && !can_settle_only {
                    prev_frame = Some(rf_owned);
                    was_tiled = true;
                    (None, None, false, 0u64, 0usize)
                } else {
                    let mut enc = tiled_encoder.take().unwrap_or_default();
                    let tiled_pixels = u64::from(rf_owned.width) * u64::from(rf_owned.height);
                    enc.set_max_strips_per_rect(effective_tiled_max_strips(
                        video_state_enc.client_platform,
                        tiled_pixels,
                    ));
                    let q_copy = job.quality;
                    let allow_settle = job.allow_lossless_settle;
                    let max_jpeg_q = job.max_jpeg_quality;
                    let enc_res = tokio::task::spawn_blocking(move || {
                        let t0 = if stats_enabled {
                            Some(Instant::now())
                        } else {
                            None
                        };
                        let res = if needs_full_encode {
                            enc.encode_next_with_options(
                                &rf_owned,
                                &q_copy,
                                force_keyframe,
                                allow_settle,
                                allow_settle_pass,
                                max_jpeg_q,
                                Instant::now(),
                            )
                        } else {
                            enc.encode_settle_pass(&rf_owned, &q_copy, allow_settle, Instant::now())
                        };
                        let task_cnt = enc.last_task_count();
                        let us = t0.map_or(0, |s| {
                            u64::try_from(s.elapsed().as_micros()).unwrap_or(u64::MAX)
                        });
                        (enc, rf_owned, res, us, task_cnt)
                    })
                    .await;

                    let Ok((enc, rf_back, res, us, task_cnt)) = enc_res else {
                        tiled_encoder = Some(TiledStreamEncoder::new());
                        continue;
                    };
                    prev_frame = Some(rf_back);
                    tiled_encoder = Some(enc);
                    was_tiled = true;
                    pending_force_keyframe = false;
                    pending_unsent_frame = false;
                    match res {
                        Ok(Some(encoded)) => {
                            let h = encoded.hash64;
                            (Some(encoded), Some(h), true, us, task_cnt)
                        }
                        Ok(None) => (None, None, false, 0, 0),
                        Err(_) => (None, None, false, 0, 0),
                    }
                }
            } else {
                if was_tiled {
                    if let Some(ref mut enc) = tiled_encoder {
                        enc.reset();
                    }
                    was_tiled = false;
                }

                let force = job.force || job.recovered_from_capture_err || pending_force_keyframe;
                let same_surface = last_display_id.as_deref()
                    == Some(job.display_id.as_str())
                    && last_dims == Some(dims);
                let recent_send =
                    last_sent_at.is_some_and(|t| t.elapsed() < Duration::from_millis(1000));

                if !has_new_pixels && !pending_unsent_frame && !force && same_surface && recent_send
                {
                    prev_frame = Some(rf_owned);
                    (None, None, false, 0u64, 0usize)
                } else {
                    let q_copy = job.quality;
                    let max_jpeg_q = job.max_jpeg_quality;
                    let prev_hash64 = last_hash64;
                    let enc_res = tokio::task::spawn_blocking(move || {
                        let t0 = if stats_enabled {
                            Some(Instant::now())
                        } else {
                            None
                        };
                        let hash64 = compute_frame_hash64(&rf_owned);
                        let skip_unchanged =
                            !force && same_surface && prev_hash64 == Some(hash64) && recent_send;
                        if skip_unchanged {
                            return (rf_owned, hash64, Ok(None), 0u64);
                        }
                        let res = if q_copy.codec == CodecPreference::Png {
                            encode_png_frame_with_hash(&rf_owned, hash64)
                        } else {
                            let effective_q = max_jpeg_q.map_or_else(
                                || jpeg_quality_for_settings(&q_copy),
                                |cap| jpeg_quality_for_settings(&q_copy).min(cap),
                            );
                            encode_jpeg_frame_with_hash(&rf_owned, effective_q, hash64)
                        };
                        let us = t0.map_or(0, |s| {
                            u64::try_from(s.elapsed().as_micros()).unwrap_or(u64::MAX)
                        });
                        (rf_owned, hash64, res.map(Some), us)
                    })
                    .await;

                    let Ok((rf_back, hash64, res, us)) = enc_res else {
                        continue;
                    };
                    prev_frame = Some(rf_back);
                    pending_force_keyframe = false;
                    pending_unsent_frame = false;
                    match res {
                        Ok(Some(encoded)) => (Some(encoded), Some(hash64), true, us, 1usize),
                        Ok(None) | Err(_) => (None, Some(hash64), false, 0, 0),
                    }
                }
            }
        };

            if stats_enabled && ran_encode {
                stats.encode_us_sum = stats.encode_us_sum.saturating_add(encode_us);
                stats.encode_count = stats.encode_count.saturating_add(1);
                stats.tasks_sum = stats.tasks_sum.saturating_add(task_count as u64);
            }

            if let Some(encoded) = encoded_opt {
                let active_codec = match encoded.codec {
                    iwr_protocol::VIDEO_CODEC_H264 => "h264",
                    iwr_protocol::VIDEO_CODEC_TILED => "tiled",
                    iwr_protocol::VIDEO_CODEC_PNG => "png",
                    _ => "jpeg",
                };
                if last_logged_codec != Some(active_codec) {
                    let prev_codec = last_logged_codec.unwrap_or("none");
                    let reason = if h264_fell_back {
                        "h264_fallback"
                    } else if prev_codec == "none" {
                        "init"
                    } else {
                        "caps_or_quality"
                    };
                    state.diag_log.log_event(
                        "codec_switch",
                        &format!(
                            "sid={} from={} to={} reason={} dims={}x{}",
                            video_state_enc.session_id,
                            prev_codec,
                            active_codec,
                            reason,
                            encoded.width,
                            encoded.height
                        ),
                    );
                    last_logged_codec = Some(active_codec);
                }
                let next_seq = sent_now.wrapping_add(1).max(1);
                video_state_enc
                    .sent_frame_seq
                    .store(next_seq, Ordering::Release);

                let frame_bytes = VideoFrameHeader {
                    codec: encoded.codec,
                    frame_seq: next_seq,
                    width: encoded.width,
                    height: encoded.height,
                    ts_ms: now_epoch_ms(),
                }
                .encode_frame(&encoded.bytes);
                let frame_bytes_len = frame_bytes.len();

                if video_tx_enc.send(frame_bytes).is_err() {
                    break;
                }
                if !encoded.is_lossless_settle {
                    let inflight = {
                        let mut abr = video_state_enc.abr.lock().unwrap_or_else(|e| e.into_inner());
                        abr.on_frame_sent(next_seq, frame_bytes_len, Instant::now());
                        abr.inflight_count()
                    };
                    video_state_enc
                        .inflight_motion
                        .store(inflight, Ordering::Release);
                }

                if stats_enabled {
                    stats.frames_sent = stats.frames_sent.saturating_add(1);
                    stats.bytes_sent = stats.bytes_sent.saturating_add(frame_bytes_len as u64);
                    if encoded.is_lossless_settle {
                        stats.settle_frames = stats.settle_frames.saturating_add(1);
                    }
                }

                if let Some(h) = new_hash64_opt {
                    last_hash64 = Some(h);
                }
                last_dims = Some(dims);
                last_display_id = Some(job.display_id);
                last_sent_at = Some(Instant::now());
            } else {
                last_dims = Some(dims);
                last_display_id = Some(job.display_id);
            }

            if stats_enabled {
                stats.maybe_flush(
                    &video_state_enc,
                    job.abr_scale,
                    job.abr_fps,
                    job.max_jpeg_quality,
                );
            }
        }
        let _ = loop_stop_tx_enc.send(true);
    };

    tokio::join!(capture_producer, encode_consumer, display_poll_task);
}

struct DeferredSessionEnd {
    delay: Duration,
    lock_grace: Duration,
    cancel_rx: watch::Receiver<bool>,
    rotate_temp: bool,
    auto_lock_on_expiry: bool,
    auto_lock_ctx: AutoLockContext,
    held_curtain_session_id: Option<String>,
}

fn cleanup_session(
    session_id: &str,
    used_temp_password: bool,
    revoke_resume: bool,
    state: &Arc<SharedHostState>,
) -> Option<DeferredSessionEnd> {
    let explicit_disconnect = revoke_resume || state.is_explicitly_disconnected(session_id);
    state.auth.cancel_approval(session_id);
    state.audio_hub.set_session_listening(session_id, false);
    state.input_dispatcher.release_session(session_id);

    let had_vd_for_session = state.virtual_display.has_session(session_id);
    if !state.fake_capture && had_vd_for_session {
        let pre_displays = state.refresh_displays_blocking();
        if !state.any_other_session_on_virtual_display(session_id, &pre_displays) {
            state
                .window_restore
                .evacuate_and_restore_before_teardown(&pre_displays, None);
        }
    }
    let vd_removed = state.virtual_display.remove_for_session(session_id);
    if vd_removed {
        state.refresh_displays_blocking();
    }

    let curtain_mgr = state.privacy_curtain.get();
    let curtain_snap = curtain_mgr.session_privacy_snapshot(session_id);
    let session_curtain_active_at_end = curtain_mgr.is_session_effective(session_id);

    let RemovedSessionInfo {
        was_authenticated_control,
        was_authenticated_desktop,
        auth_kind,
        unattended_curtain_activated,
        local_emergency_exit_triggered,
        previous_active_display_id,
    } = state.remove_session_record(session_id);
    state.sync_session_keep_awake_blocking();
    state.sync_snug_observation();

    if !state.fake_capture && !had_vd_for_session && state.has_active_desktop_sessions() {
        if let Some(ref prev_disp_id) = previous_active_display_id {
            let pre_displays = state.refresh_displays_blocking();
            let was_virtual_or_snug = pre_displays.iter().any(|d| {
                d.id == *prev_disp_id && (d.is_virtual == Some(true) || is_snug_display(d))
            });
            if was_virtual_or_snug
                && !state.any_other_session_on_virtual_display(session_id, &pre_displays)
            {
                state
                    .window_restore
                    .evacuate_and_restore_preserving_baseline(&pre_displays, None);
            }
        }
    }

    if !explicit_disconnect && was_authenticated_control {
        state.resume_store.save_privacy_state(
            session_id,
            ResumedPrivacyState {
                auto_decision: curtain_snap.0,
                override_val: curtain_snap.1,
                unattended_curtain_activated,
                local_emergency_exit_triggered,
            },
        );
    }

    let (temp_policy, auto_lock_policy) = {
        let cfg = state.config.read().unwrap_or_else(|e| e.into_inner());
        (cfg.temp_password_policy, cfg.auto_lock_on_disconnect)
    };
    let last_control_ended = was_authenticated_control && !state.has_active_control_sessions();
    let auto_lock_ctx = AutoLockContext {
        was_locked_on_connect: state.was_locked_on_connect(),
        auth_kind,
        unattended_curtain_activated,
        session_curtain_active_at_end,
        local_emergency_exit_triggered,
        recent_genuine_local_input: if state.fake_capture {
            false
        } else {
            is_recent_genuine_local_input(
                raw_os_hid_idle_secs(),
                state.remote_input.since_last_remote_input_secs(),
            )
        },
        lock_screen_reachable: is_lock_screen_reachable(state.fake_capture),
    };
    let will_auto_lock =
        last_control_ended && should_auto_lock_with_context(auto_lock_policy, &auto_lock_ctx);
    let explicit_auto_lock = !state.is_shutting_down() && explicit_disconnect && will_auto_lock;
    let hold_curtain_for_drop_lock =
        !state.is_shutting_down() && !explicit_disconnect && will_auto_lock;

    let (mut curtain_effective, mut curtain_changed) = if explicit_auto_lock {
        // Case A zero-exposure order: evacuate & tear down virtual displays & restore windows -> lock -> release curtain.
        if !state.has_active_desktop_sessions() {
            if !state.fake_capture {
                let all_displays = state.refresh_displays_blocking();
                state
                    .window_restore
                    .evacuate_and_restore_before_teardown(&all_displays, None);
            }
            state.virtual_display.reconcile_idle();
            if !state.fake_capture && cfg!(target_os = "macos") {
                let _ = request_snug_graceful_teardown();
            }
            let physical_displays = state.refresh_displays_blocking();
            state.window_restore.restore_and_clear(&physical_displays);
            state.sync_macos_dock_autohide();
            state.sync_windows_virtual_taskbar();
        }
        state
            .screen_lock
            .lock_now(state.input_dispatcher.backend().as_ref());
        state.privacy_curtain.get().release_session(session_id)
    } else if hold_curtain_for_drop_lock {
        // Case B: keep session_id held in privacy_curtain during the short drop_auto_lock_grace window
        // so the physical monitor stays black until lock_now completes (or AuthResume cancels).
        (state.privacy_curtain.get().is_active(), false)
    } else {
        state.privacy_curtain.get().release_session(session_id)
    };

    let resume_action = state
        .resume_store
        .on_session_ended(session_id, explicit_disconnect);
    let mut deferred_end = None;
    match resume_action {
        Some(SessionEndAction::RotateImmediately) => {
            if hold_curtain_for_drop_lock {
                if !state.is_shutting_down() && !state.has_active_control_sessions() {
                    state
                        .screen_lock
                        .lock_now(state.input_dispatcher.backend().as_ref());
                }
                let (eff, changed) = state.privacy_curtain.get().release_session(session_id);
                if changed {
                    curtain_effective = eff;
                    curtain_changed = true;
                }
            }
            if used_temp_password && temp_policy == TempPasswordPolicy::AfterSession {
                if state.has_active_control_sessions() {
                    state
                        .pending_temp_pw_rotate_on_control_idle
                        .store(true, Ordering::Release);
                } else {
                    state.rotate_temp_password();
                }
            }
        }
        Some(SessionEndAction::ScheduleDeferredRotation {
            delay,
            cancel_rx,
            rotate_temp,
        }) => {
            let should_rotate =
                rotate_temp && used_temp_password && temp_policy == TempPasswordPolicy::AfterSession;
            if should_rotate || will_auto_lock {
                let lock_grace = delay.min(state.drop_auto_lock_grace);
                deferred_end = Some(DeferredSessionEnd {
                    delay,
                    lock_grace,
                    cancel_rx,
                    rotate_temp: should_rotate,
                    auto_lock_on_expiry: will_auto_lock,
                    auto_lock_ctx,
                    held_curtain_session_id: hold_curtain_for_drop_lock
                        .then(|| session_id.to_string()),
                });
            } else if hold_curtain_for_drop_lock {
                if !state.is_shutting_down() && !state.has_active_control_sessions() {
                    state
                        .screen_lock
                        .lock_now(state.input_dispatcher.backend().as_ref());
                }
                let (eff, changed) = state.privacy_curtain.get().release_session(session_id);
                if changed {
                    curtain_effective = eff;
                    curtain_changed = true;
                }
            }
        }
        None => {
            if hold_curtain_for_drop_lock {
                if !state.is_shutting_down() && !state.has_active_control_sessions() {
                    state
                        .screen_lock
                        .lock_now(state.input_dispatcher.backend().as_ref());
                }
                let (eff, changed) = state.privacy_curtain.get().release_session(session_id);
                if changed {
                    curtain_effective = eff;
                    curtain_changed = true;
                }
            }
        }
    }

    if last_control_ended
        && !state.is_shutting_down()
        && temp_policy == TempPasswordPolicy::AfterSession
        && state
            .pending_temp_pw_rotate_on_control_idle
            .swap(false, Ordering::AcqRel)
    {
        state.rotate_temp_password();
    }

    if curtain_changed {
        if !curtain_effective {
            state.diag_log.log_event(
                "privacy_curtain_exit",
                &format!("sid={session_id} reason=disconnect"),
            );
        }
        state.emit_event(HostRuntimeEvent::PrivacyCurtainChanged {
            enabled: curtain_effective,
        });
        state.broadcast_control(
            &DirectControlMsg::PrivacyState {
                enabled: curtain_effective,
            },
            Some(session_id),
        );
    }

    if vd_removed || curtain_changed {
        state.emit_event(HostRuntimeEvent::VirtualDisplayChanged {
            status: state.virtual_display_status(),
        });
    }

    if !explicit_auto_lock && !state.has_active_desktop_sessions() {
        state.virtual_display.reconcile_idle();
        state.virtual_display.restore_virtual_taskbars();
        if was_authenticated_desktop && !state.fake_capture {
            if cfg!(target_os = "macos") {
                schedule_macos_idle_disconnect_cleanup(state);
            } else if cfg!(windows) {
                schedule_windows_idle_disconnect_cleanup(state);
            }
        }
    }

    deferred_end
}

fn release_held_curtain(st: &Arc<SharedHostState>, held_sid: Option<&str>) {
    let Some(sid) = held_sid else {
        return;
    };
    let (curtain_effective, curtain_changed) = st.privacy_curtain.get().release_session(sid);
    if curtain_changed {
        if !curtain_effective {
            st.diag_log.log_event(
                "privacy_curtain_exit",
                &format!("sid={sid} reason=disconnect_grace_expired"),
            );
        }
        st.emit_event(HostRuntimeEvent::PrivacyCurtainChanged {
            enabled: curtain_effective,
        });
        st.broadcast_control(
            &DirectControlMsg::PrivacyState {
                enabled: curtain_effective,
            },
            None,
        );
        st.emit_event(HostRuntimeEvent::VirtualDisplayChanged {
            status: st.virtual_display_status(),
        });
    }
}

fn apply_session_end_action(action: DeferredSessionEnd, state: &Arc<SharedHostState>) {
    let DeferredSessionEnd {
        delay,
        lock_grace,
        mut cancel_rx,
        rotate_temp,
        auto_lock_on_expiry,
        mut auto_lock_ctx,
        held_curtain_session_id,
    } = action;
    let expected_epoch = state.auth.temp_password_epoch();
    let st = state.clone();
    let mut shutdown_rx = state.subscribe_shutdown();
    tokio::spawn(async move {
        enum GraceWake {
            Shutdown,
            Cancelled,
            Elapsed,
        }

        // Phase 1: short lock grace (up to lock_grace) while holding any session privacy curtain.
        let wake = tokio::select! {
            _ = wait_watch_true(&mut shutdown_rx) => GraceWake::Shutdown,
            _ = wait_watch_true(&mut cancel_rx) => GraceWake::Cancelled,
            _ = tokio::time::sleep(lock_grace) => GraceWake::Elapsed,
        };

        match wake {
            GraceWake::Shutdown => {
                release_held_curtain(&st, held_curtain_session_id.as_deref());
                return;
            }
            GraceWake::Cancelled => {
                if held_curtain_session_id.is_some() {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    release_held_curtain(&st, held_curtain_session_id.as_deref());
                }
                return;
            }
            GraceWake::Elapsed => {
                if *cancel_rx.borrow() {
                    if held_curtain_session_id.is_some() {
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        release_held_curtain(&st, held_curtain_session_id.as_deref());
                    }
                    return;
                }
                if st.is_shutting_down() {
                    release_held_curtain(&st, held_curtain_session_id.as_deref());
                    return;
                }
                if auto_lock_on_expiry && !st.has_active_control_sessions() {
                    let auto_lock_policy = st
                        .config
                        .read()
                        .unwrap_or_else(|e| e.into_inner())
                        .auto_lock_on_disconnect;
                    let st_lock = st.clone();
                    let _ = tokio::task::spawn_blocking(move || {
                        if !st_lock.fake_capture
                            && is_recent_genuine_local_input(
                                raw_os_hid_idle_secs(),
                                st_lock.remote_input.since_last_remote_input_secs(),
                            )
                        {
                            auto_lock_ctx.recent_genuine_local_input = true;
                        }
                        if should_auto_lock_with_context(auto_lock_policy, &auto_lock_ctx) {
                            st_lock
                                .screen_lock
                                .lock_now(st_lock.input_dispatcher.backend().as_ref());
                        }
                    })
                    .await;
                }
                release_held_curtain(&st, held_curtain_session_id.as_deref());
            }
        }

        // Phase 2: remaining resume window for temp password rotation.
        if !rotate_temp {
            return;
        }
        let rem = delay.saturating_sub(lock_grace);
        if !rem.is_zero() {
            tokio::select! {
                _ = wait_watch_true(&mut shutdown_rx) => return,
                _ = wait_watch_true(&mut cancel_rx) => return,
                _ = tokio::time::sleep(rem) => {}
            }
        }
        if *cancel_rx.borrow() || st.is_shutting_down() {
            return;
        }
        let policy = st
            .config
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .temp_password_policy;
        if policy == TempPasswordPolicy::AfterSession {
            if st.has_active_control_sessions() {
                st.pending_temp_pw_rotate_on_control_idle
                    .store(true, Ordering::Release);
            } else if let Some(passwords) = st.auth.refresh_temp_password_if_epoch(expected_epoch) {
                st.pending_temp_pw_rotate_on_control_idle
                    .store(false, Ordering::Release);
                st.emit_event(HostRuntimeEvent::PasswordsChanged { passwords });
            }
        }
    });
}

fn schedule_macos_idle_disconnect_cleanup(state: &Arc<SharedHostState>) {
    let Ok(handle) = tokio::runtime::Handle::try_current() else {
        return;
    };
    let st = state.clone();
    let mut shutdown_rx = state.subscribe_shutdown();
    handle.spawn(async move {
        let st_init = st.clone();
        let Ok((teardown_sent, mut prev_ids)) = tokio::task::spawn_blocking(move || {
            let status = st_init.virtual_display_status();
            let cached = st_init.cached_displays();
            let has_virtual = !status.displays.is_empty()
                || cached
                    .iter()
                    .any(|d| d.is_virtual == Some(true) || is_snug_display(d))
                || is_snug_running();
            if has_virtual && !st_init.has_active_desktop_sessions() {
                st_init.sync_snug_observation();
                let all_displays = st_init.refresh_displays_blocking();
                st_init
                    .window_restore
                    .evacuate_and_restore_before_teardown(&all_displays, None);
            }
            let sent = if has_virtual && !st_init.has_active_desktop_sessions() {
                st_init.sync_snug_observation();
                request_snug_graceful_teardown()
            } else {
                false
            };
            let ids: Vec<String> = status.displays.into_iter().map(|d| d.id).collect();
            (sent, ids)
        })
        .await
        else {
            return;
        };

        if teardown_sent {
            // Fast 250ms poll up to 10s (40 iterations), with fallback up to 20s (80 iterations total).
            for iter in 0..80 {
                if st.is_shutting_down() || st.has_active_desktop_sessions() {
                    return;
                }
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_millis(250)) => {},
                    _ = shutdown_rx.changed() => return,
                }
                if st.is_shutting_down() || st.has_active_desktop_sessions() {
                    return;
                }
                let st_poll = st.clone();
                let Ok((fresh, status)) = tokio::task::spawn_blocking(move || {
                    let fresh = st_poll.refresh_displays_blocking();
                    let status = st_poll.virtual_display_status();
                    (fresh, status)
                })
                .await
                else {
                    return;
                };
                let next_ids: Vec<String> = status.displays.iter().map(|d| d.id.clone()).collect();
                if next_ids != prev_ids {
                    prev_ids = next_ids;
                    st.emit_event(HostRuntimeEvent::VirtualDisplayChanged { status });
                }
                let still_has_virtual = !prev_ids.is_empty()
                    || fresh
                        .iter()
                        .any(|d| d.is_virtual == Some(true) || is_snug_display(d));
                if !still_has_virtual || (iter >= 39 && !is_snug_running()) {
                    break;
                }
            }
        }

        if !st.is_shutting_down() && !st.has_active_desktop_sessions() {
            let st_restore = st.clone();
            let _ = tokio::task::spawn_blocking(move || {
                let physical_displays = st_restore.refresh_displays_blocking();
                st_restore
                    .window_restore
                    .restore_and_clear(&physical_displays);
                st_restore.sync_macos_dock_autohide();
                st_restore.sync_windows_virtual_taskbar();
            })
            .await;
        }
    });
}

struct DockRestoreRetryGuard(Arc<SharedHostState>);

impl Drop for DockRestoreRetryGuard {
    fn drop(&mut self) {
        self.0
            .dock_restore_retry_running
            .store(false, Ordering::Release);
    }
}

fn schedule_macos_dock_restore_retry_if_needed(state: &Arc<SharedHostState>) {
    if state.is_shutting_down() || !state.dock_autohide.has_pending_restore() {
        return;
    }
    let Ok(handle) = tokio::runtime::Handle::try_current() else {
        return;
    };
    if state
        .dock_restore_retry_running
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    let st = state.clone();
    let mut shutdown_rx = state.subscribe_shutdown();
    let retry_guard = DockRestoreRetryGuard(state.clone());
    handle.spawn(async move {
        let _retry_guard = retry_guard;
        let mut iter: u32 = 0;
        loop {
            if st.is_shutting_down() || !st.dock_autohide.has_pending_restore() {
                return;
            }
            let sleep_ms = if iter < 60 { 500 } else { 2000 };
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_millis(sleep_ms)) => {},
                _ = shutdown_rx.changed() => return,
            }
            if st.is_shutting_down() || !st.dock_autohide.has_pending_restore() {
                return;
            }
            let st_tick = st.clone();
            let attempt_reconcile = if iter < 60 { iter % 4 == 3 } else { true };
            iter = iter.saturating_add(1);
            let _ = tokio::task::spawn_blocking(move || {
                if attempt_reconcile || !st_tick.screen_lock.detect_status(false).locked {
                    st_tick
                        .dock_autohide
                        .reconcile_with(|| st_tick.has_active_session_on_virtual_display());
                }
            })
            .await;
            if !st.dock_autohide.has_pending_restore() {
                return;
            }
        }
    });
}

fn schedule_windows_idle_disconnect_cleanup(state: &Arc<SharedHostState>) {
    let Ok(handle) = tokio::runtime::Handle::try_current() else {
        return;
    };
    let st = state.clone();
    let mut shutdown_rx = state.subscribe_shutdown();
    handle.spawn(async move {
        let st_pre = st.clone();
        let _ = tokio::task::spawn_blocking(move || {
            if !st_pre.is_shutting_down() && !st_pre.has_active_desktop_sessions() {
                let all_displays = st_pre.refresh_displays_blocking();
                if all_displays
                    .iter()
                    .any(|d| d.is_virtual == Some(true) || is_snug_display(d))
                {
                    st_pre
                        .window_restore
                        .evacuate_and_restore_before_teardown(&all_displays, None);
                }
            }
        })
        .await;
        let mut prev_ids: Vec<String> = st
            .virtual_display_status()
            .displays
            .into_iter()
            .map(|d| d.id)
            .collect();
        for _ in 0..10 {
            if st.is_shutting_down() || st.has_active_desktop_sessions() {
                return;
            }
            let st_poll = st.clone();
            let Ok((fresh, status)) = tokio::task::spawn_blocking(move || {
                let fresh = st_poll.refresh_displays_blocking();
                let status = st_poll.virtual_display_status();
                (fresh, status)
            })
            .await
            else {
                return;
            };
            let next_ids: Vec<String> = status.displays.iter().map(|d| d.id.clone()).collect();
            let manual_vd_count = next_ids.len();
            if next_ids != prev_ids {
                prev_ids = next_ids;
                st.emit_event(HostRuntimeEvent::VirtualDisplayChanged { status });
            }
            let os_virtual_count = fresh.iter().filter(|d| d.is_virtual == Some(true)).count();
            if os_virtual_count <= manual_vd_count {
                break;
            }
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_millis(150)) => {},
                _ = shutdown_rx.changed() => return,
            }
        }
        if !st.is_shutting_down() && !st.has_active_desktop_sessions() {
            let st_restore = st.clone();
            let _ = tokio::task::spawn_blocking(move || {
                let physical_displays = st_restore.refresh_displays_blocking();
                st_restore
                    .window_restore
                    .restore_and_clear(&physical_displays);
                st_restore.sync_macos_dock_autohide();
                st_restore.sync_windows_virtual_taskbar();
            })
            .await;
        }
    });
}

pub(crate) fn refresh_temp_and_emit(state: &SharedHostState) -> PasswordSnapshot {
    let passwords = state.auth.refresh_temp_password();
    state.resume_store.revoke_temp_password_tokens();
    state.emit_event(HostRuntimeEvent::PasswordsChanged {
        passwords: passwords.clone(),
    });
    passwords
}

pub(crate) fn set_perm_and_emit(
    state: &SharedHostState,
    pw: Option<&str>,
) -> Result<PasswordSnapshot, String> {
    let passwords = state.auth.set_permanent_password(pw)?;
    state.emit_event(HostRuntimeEvent::PasswordsChanged {
        passwords: passwords.clone(),
    });
    Ok(passwords)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    struct CountingCaptureBackend {
        inner: iwr_capture::SyntheticCaptureBackend,
        list_calls: AtomicUsize,
    }

    impl CountingCaptureBackend {
        fn new() -> Self {
            Self {
                inner: iwr_capture::SyntheticCaptureBackend::new(),
                list_calls: AtomicUsize::new(0),
            }
        }
    }

    impl CaptureBackend for CountingCaptureBackend {
        fn list_displays(&self) -> Vec<DisplayInfo> {
            self.list_calls.fetch_add(1, Ordering::SeqCst);
            self.inner.list_displays()
        }

        fn capture_rgba(&self, display_id: &str) -> Result<iwr_capture::RawRgbaFrame, String> {
            self.inner.capture_rgba(display_id)
        }

        fn capture_rgba_into(
            &self,
            display_id: &str,
            include_cursor: bool,
            out: &mut iwr_capture::RawRgbaFrame,
        ) -> Result<(), String> {
            self.inner
                .capture_rgba_into(display_id, include_cursor, out)
        }

        fn query_cursor_shape(&self) -> RemoteCursorShape {
            self.inner.query_cursor_shape()
        }

        fn upsert_virtual_display(&self, info: DisplayInfo) {
            self.inner.upsert_virtual_display(info);
        }

        fn remove_virtual_display(&self, id: &str) -> bool {
            self.inner.remove_virtual_display(id)
        }

        fn list_virtual_displays(&self) -> Vec<DisplayInfo> {
            self.inner.list_virtual_displays()
        }
    }

    #[tokio::test]
    async fn resolve_input_bounds_reads_cached_snapshot_without_calling_list_displays() {
        let cfg = HostServerConfig {
            bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
            fake_capture: true,
            fake_vdd: true,
            fake_windows: true,
            ..Default::default()
        };

        let state = start_host_server(cfg).expect("start host server");
        let counting = Arc::new(CountingCaptureBackend::new());
        let initial = counting.list_displays();
        assert_eq!(counting.list_calls.load(Ordering::SeqCst), 1);

        // Replace cached_displays snapshot and verify 100 input bound lookups + injections invoke 0 list_displays()
        *state.cached_displays.write().unwrap() = initial;
        let calls_before = counting.list_calls.load(Ordering::SeqCst);
        for i in 0..100 {
            let (active_bounds, virtual_bounds) = state.resolve_input_bounds("primary");
            let frac = f64::from(i) / 100.0;
            state.input_dispatcher.inject(
                "sess-bench",
                active_bounds,
                virtual_bounds,
                &InputEvent::MouseMove { x: frac, y: frac },
            );
        }
        assert_eq!(counting.list_calls.load(Ordering::SeqCst), calls_before);
        assert_eq!(state.recorded_input_ops().len(), 100);

        // Manual virtual display creation immediately updates cached_displays
        let vd = state
            .create_manual_virtual_display(
                VirtualDisplayPreset::Phone,
                Some(393),
                Some(852),
                Some(2.0),
            )
            .expect("create manual vd");
        let (vd_active, vd_union) = state.resolve_input_bounds(&vd.id);
        let expected_vd_bounds =
            DisplayBounds::from_display_info_for_platform(&vd, Platform::current());
        assert_eq!(
            (vd_active.width, vd_active.height),
            (expected_vd_bounds.width, expected_vd_bounds.height)
        );
        assert!(vd_union.width >= 1280 + expected_vd_bounds.width);

        assert!(state.remove_manual_virtual_display(&vd.id));
        assert_eq!(state.cached_displays().len(), 1);

        state.shutdown();
    }

    #[tokio::test]
    async fn config_quality_and_clipboard_sync_wire_initial_and_live_patches() {
        let cfg = HostServerConfig {
            bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
            fake_capture: true,
            fake_vdd: true,
            fake_windows: true,
            quality: QualitySettings {
                preset: iwr_protocol::QualityPreset::Hd,
                bitrate_kbps: Some(25_000),
                fps: Some(60),
                codec: CodecPreference::Png,
            },
            clipboard_sync: false,
            ..Default::default()
        };

        let state = start_host_server(cfg).expect("start host server");
        assert!(!state.is_clipboard_sync_enabled());
        assert_eq!(
            state.config.read().unwrap().quality,
            QualitySettings {
                preset: iwr_protocol::QualityPreset::Hd,
                bitrate_kbps: Some(25_000),
                fps: Some(60),
                codec: CodecPreference::Png,
            }
        );

        let video_state = Arc::new(SessionVideoState {
            session_id: "sess-clip".to_string(),
            peer_ip: "127.0.0.1".to_string(),
            client_platform: Platform::Macos,
            session_mode: SessionMode::Control,
            permissions: Permissions::default(),
            active_display_id: RwLock::new("primary".to_string()),
            active_is_virtual: AtomicBool::new(false),
            last_announced_displays: Mutex::new(state.cached_displays()),
            user_selected_display: AtomicBool::new(false),
            wants_virtual_display: AtomicBool::new(false),
            snug_switched: AtomicBool::new(false),
            last_snug_companion: AtomicBool::new(false),
            session_started_at: Instant::now(),
            controller_viewport: Mutex::new(None),
            user_overrode_quality: AtomicBool::new(false),
            can_control: true,
            can_terminal: true,
            quality: RwLock::new(state.config.read().unwrap().quality.clone()),
            tiled_codec: AtomicBool::new(false),
        h264_codec: AtomicBool::new(false),
            max_inflight: AtomicU32::new(MAX_INFLIGHT_VIDEO_FRAMES as u32),
            lossless_settle: AtomicBool::new(false),
            cursor_shape_enabled: AtomicBool::new(false),
            text_focus_enabled: AtomicBool::new(false),
            text_focus_gen: AtomicU64::new(0),
            text_focus_pointer: Mutex::new(TextFocusPointerState::default()),
            user_wants_audio: AtomicBool::new(false),
            audio_enabled: AtomicBool::new(false),
            sent_frame_seq: AtomicU32::new(0),
            acked_frame_seq: AtomicU32::new(0),
        inflight_motion: AtomicU32::new(0),
        last_frame_pixels: AtomicU64::new(0),
        output_scale_permille: AtomicU16::new(1000),
            force_refresh: AtomicBool::new(false),
            display_reconcile_epoch: AtomicU64::new(0),
            display_commit_lock: Arc::new(Mutex::new(())),
            screen_locked: AtomicBool::new(false),
            last_capture_err_ms: AtomicU64::new(0),
            last_input_wake_ms: AtomicU64::new(0),
            capture_shot_inflight: Arc::new(AtomicUsize::new(0)),
            wake_notify: Notify::new(),
            auth_dialog_wake: Notify::new(),
            abr: Mutex::new(AbrController::new()),
        });
        let file_state = Arc::new(Mutex::new(SessionFileState::new()));
        let mut clipboard_image_rx = ActiveClipboardImageRx::default();
        let (term_tx, _term_rx) = mpsc::channel(8);
        let term_state = SessionTerminalState::new(term_tx, SessionMode::Control);
        let active_downloads: Arc<Mutex<HashMap<String, DownloadFlowState>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let (ctrl_tx, _ctrl_rx) = mpsc::unbounded_channel();
        let (bulk_tx, _bulk_rx) = mpsc::unbounded_channel();
        let (workbench_tx, _workbench_rx) = mpsc::unbounded_channel();
        let (display_tx, _display_rx) = mpsc::unbounded_channel();
        let mut control_tasks = JoinSet::new();
        let (_stop_tx, stop_rx) = watch::channel(false);

        // While clipboard_sync == false, incoming controller clipboard text must be ignored.
        let keep = handle_session_control(
            "sess-clip",
            SessionMode::Control,
            Permissions::default(),
            DirectControlMsg::Clipboard {
                text: "blocked-while-disabled".to_string(),
            },
            &video_state,
            &file_state,
            &term_state,
            &mut clipboard_image_rx,
            &active_downloads,
            &ctrl_tx,
            &bulk_tx,
            &workbench_tx,
            &display_tx,
            &mut control_tasks,
            &stop_rx,
            &state,
        );
        assert!(keep);
        assert_eq!(state.clipboard.read_text(), "");

        // Live config patch updates both quality (via watch channel too!) and clipboard_sync.
        let mut q_rx = state.subscribe_quality();
        let patched_quality = QualitySettings {
            preset: iwr_protocol::QualityPreset::Smooth,
            bitrate_kbps: Some(4_000),
            fps: Some(30),
            codec: CodecPreference::Jpeg,
        };
        state.update_config(HostConfigPatch {
            quality: Some(patched_quality.clone()),
            clipboard_sync: Some(true),
            ..HostConfigPatch::default()
        });
        assert!(state.is_clipboard_sync_enabled());
        assert_eq!(state.config.read().unwrap().quality, patched_quality);
        assert!(q_rx.has_changed().unwrap_or(false));
        assert_eq!(*q_rx.borrow_and_update(), patched_quality);

        // Once clipboard_sync == true, incoming controller clipboard writes succeed.
        let keep2 = handle_session_control(
            "sess-clip",
            SessionMode::Control,
            Permissions::default(),
            DirectControlMsg::Clipboard {
                text: "synced-after-enable".to_string(),
            },
            &video_state,
            &file_state,
            &term_state,
            &mut clipboard_image_rx,
            &active_downloads,
            &ctrl_tx,
            &bulk_tx,
            &workbench_tx,
            &display_tx,
            &mut control_tasks,
            &stop_rx,
            &state,
        );
        assert!(keep2);
        assert_eq!(state.clipboard.read_text(), "synced-after-enable");

        state.shutdown();
    }

    #[tokio::test]
    async fn snug_virtual_display_ensure_and_resize_switches_aspect_and_suppresses_toast_spam() {
        let cfg = HostServerConfig {
            bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
            fake_capture: true,
            fake_vdd: false,
            fake_snug_companion: true,
            fake_windows: true,
            ..Default::default()
        };
        let state = start_host_server(cfg).expect("start host server");
        state.capture.upsert_virtual_display(DisplayInfo {
            id: "cg-10".to_string(),
            name: "Snug 手机屏".to_string(),
            x: 1280,
            y: 0,
            width: 1320,
            height: 2868,
            scale_factor: 3.0,
            primary: false,
            is_virtual: Some(true),
            preset: Some(VirtualDisplayPreset::Phone),
        });
        state.capture.upsert_virtual_display(DisplayInfo {
            id: "cg-11".to_string(),
            name: "Snug iPad Pro".to_string(),
            x: 2600,
            y: 0,
            width: 2420,
            height: 1668,
            scale_factor: 2.0,
            primary: false,
            is_virtual: Some(true),
            preset: Some(VirtualDisplayPreset::Tablet),
        });

        let video_state = Arc::new(SessionVideoState {
            session_id: "sess-snug".to_string(),
            peer_ip: "127.0.0.1".to_string(),
            client_platform: Platform::Macos,
            session_mode: SessionMode::Control,
            permissions: Permissions::default(),
            active_display_id: RwLock::new("synthetic-0".to_string()),
            active_is_virtual: AtomicBool::new(false),
            last_announced_displays: Mutex::new(state.cached_displays()),
            user_selected_display: AtomicBool::new(false),
            wants_virtual_display: AtomicBool::new(true),
            snug_switched: AtomicBool::new(false),
            last_snug_companion: AtomicBool::new(true),
            session_started_at: Instant::now(),
            controller_viewport: Mutex::new(None),
            user_overrode_quality: AtomicBool::new(false),
            can_control: true,
            can_terminal: true,
            quality: RwLock::new(state.config.read().unwrap().quality.clone()),
            tiled_codec: AtomicBool::new(false),
        h264_codec: AtomicBool::new(false),
            max_inflight: AtomicU32::new(MAX_INFLIGHT_VIDEO_FRAMES as u32),
            lossless_settle: AtomicBool::new(false),
            cursor_shape_enabled: AtomicBool::new(false),
            text_focus_enabled: AtomicBool::new(false),
            text_focus_gen: AtomicU64::new(0),
            text_focus_pointer: Mutex::new(TextFocusPointerState::default()),
            user_wants_audio: AtomicBool::new(false),
            audio_enabled: AtomicBool::new(false),
            sent_frame_seq: AtomicU32::new(0),
            acked_frame_seq: AtomicU32::new(0),
        inflight_motion: AtomicU32::new(0),
        last_frame_pixels: AtomicU64::new(0),
        output_scale_permille: AtomicU16::new(1000),
            force_refresh: AtomicBool::new(false),
            display_reconcile_epoch: AtomicU64::new(0),
            display_commit_lock: Arc::new(Mutex::new(())),
            screen_locked: AtomicBool::new(false),
            last_capture_err_ms: AtomicU64::new(0),
            last_input_wake_ms: AtomicU64::new(0),
            capture_shot_inflight: Arc::new(AtomicUsize::new(0)),
            wake_notify: Notify::new(),
            auth_dialog_wake: Notify::new(),
            abr: Mutex::new(AbrController::new()),
        });
        let (ctrl_tx, mut ctrl_rx) = mpsc::unbounded_channel();
        let (_stop_tx, stop_rx) = watch::channel(false);

        let drain_msgs =
            |rx: &mut mpsc::UnboundedReceiver<CtrlOutboundItem>| -> Vec<DirectControlMsg> {
                let mut out = Vec::new();
                while let Ok(item) = rx.try_recv() {
                    if let CtrlOutboundItem::Frame {
                        channel: CHAN_CONTROL,
                        payload,
                    } = item
                    {
                        out.push(decode_json_slice(&payload).expect("decode DirectControlMsg"));
                    }
                }
                out
            };

        // 1. Initial Ensure(Phone) selects cg-10 and emits snug_display_active once.
        execute_display_task(
            "sess-snug",
            DisplayTask::VirtualDisplay {
                action: VirtualDisplayAction::Ensure,
                width: Some(393),
                height: Some(852),
                scale_factor: Some(3.0),
                preset: Some(VirtualDisplayPreset::Phone),
                clarity: None,
            },
            &video_state,
            &ctrl_tx,
            &state,
            &stop_rx,
        )
        .await;
        let msgs1 = drain_msgs(&mut ctrl_rx);
        assert!(msgs1.iter().any(|m| matches!(
            m,
            DirectControlMsg::DisplayChanged { active_display_id, .. } if active_display_id == "cg-10"
        )));
        assert_eq!(
            msgs1
                .iter()
                .filter(|m| matches!(m, DirectControlMsg::Notice { code, .. } if code == "snug_display_active"))
                .count(),
            1
        );

        // 2. Duplicate Ensure(Phone) while already on cg-10 must NOT re-emit snug_display_active toast.
        execute_display_task(
            "sess-snug",
            DisplayTask::VirtualDisplay {
                action: VirtualDisplayAction::Ensure,
                width: Some(393),
                height: Some(852),
                scale_factor: Some(3.0),
                preset: Some(VirtualDisplayPreset::Phone),
                clarity: None,
            },
            &video_state,
            &ctrl_tx,
            &state,
            &stop_rx,
        )
        .await;
        let msgs2 = drain_msgs(&mut ctrl_rx);
        assert!(
            !msgs2
                .iter()
                .any(|m| matches!(m, DirectControlMsg::Notice { .. })),
            "duplicate Ensure on active Snug display must not spam Notice"
        );

        // 3. Routine portrait Resize while already on cg-10 is a silent no-op.
        execute_display_task(
            "sess-snug",
            DisplayTask::VirtualDisplay {
                action: VirtualDisplayAction::Resize,
                width: Some(1290),
                height: Some(2796),
                scale_factor: Some(3.0),
                preset: None,
                clarity: None,
            },
            &video_state,
            &ctrl_tx,
            &state,
            &stop_rx,
        )
        .await;
        assert!(
            drain_msgs(&mut ctrl_rx).is_empty(),
            "Resize matching current Snug display must emit neither DisplayChanged nor Notice"
        );

        // 4. Landscape Resize switches to cg-11 (Snug iPad Pro) with DisplayChanged and zero toast/unavailable Notice.
        execute_display_task(
            "sess-snug",
            DisplayTask::VirtualDisplay {
                action: VirtualDisplayAction::Resize,
                width: Some(2732),
                height: Some(2048),
                scale_factor: Some(2.0),
                preset: None,
                clarity: None,
            },
            &video_state,
            &ctrl_tx,
            &state,
            &stop_rx,
        )
        .await;
        let msgs4 = drain_msgs(&mut ctrl_rx);
        assert!(msgs4.iter().any(|m| matches!(
            m,
            DirectControlMsg::DisplayChanged { active_display_id, .. } if active_display_id == "cg-11"
        )));
        assert!(
            !msgs4
                .iter()
                .any(|m| matches!(m, DirectControlMsg::Notice { .. })),
            "Resize switching Snug orientation must not emit toast or unavailable Notice"
        );

        state.shutdown();
    }

    #[test]
    fn transient_secure_desktop_error_classifier_excludes_macos_and_matches_win32() {
        assert!(!is_transient_secure_desktop_error(
            "CGDisplayCreateImage returned NULL (Screen Recording permission required)"
        ));
        assert!(!is_transient_secure_desktop_error(
            "macos_screen_permission_denied"
        ));
        assert!(!is_transient_secure_desktop_error("sck_no_frame_yet"));

        assert!(is_transient_secure_desktop_error(
            "BitBlt screen capture failed (error 5)"
        ));
        assert!(is_transient_secure_desktop_error(
            "BitBlt screen capture failed (error 6)"
        ));
        assert!(is_transient_secure_desktop_error(
            "GetDC(desktop) returned NULL"
        ));
        assert!(is_transient_secure_desktop_error("DXGI_ERROR_ACCESS_LOST"));
    }

    #[tokio::test]
    async fn lock_gate_rejects_file_end_and_non_lock_special_actions_and_guards_select_display() {
        let dl_dir = std::env::temp_dir().join(format!(
            "iwr-srv-lock-gate-{}-{}",
            std::process::id(),
            now_epoch_ms()
        ));
        std::fs::create_dir_all(&dl_dir).unwrap();
        let cfg = HostServerConfig {
            bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
            fake_capture: true,
            fake_vdd: true,
            fake_windows: true,
            download_dir: dl_dir.clone(),
            sandbox_files: true,
            ..Default::default()
        };
        let state = start_host_server(cfg).expect("start host server");

        let video_state = Arc::new(SessionVideoState {
            session_id: "sess-lock-gate".to_string(),
            peer_ip: "127.0.0.1".to_string(),
            client_platform: Platform::Macos,
            session_mode: SessionMode::Control,
            permissions: Permissions::default(),
            active_display_id: RwLock::new("primary".to_string()),
            active_is_virtual: AtomicBool::new(false),
            last_announced_displays: Mutex::new(state.cached_displays()),
            user_selected_display: AtomicBool::new(false),
            wants_virtual_display: AtomicBool::new(false),
            snug_switched: AtomicBool::new(false),
            last_snug_companion: AtomicBool::new(false),
            session_started_at: Instant::now(),
            controller_viewport: Mutex::new(None),
            user_overrode_quality: AtomicBool::new(false),
            can_control: true,
            can_terminal: true,
            quality: RwLock::new(state.config.read().unwrap().quality.clone()),
            tiled_codec: AtomicBool::new(false),
        h264_codec: AtomicBool::new(false),
            max_inflight: AtomicU32::new(MAX_INFLIGHT_VIDEO_FRAMES as u32),
            lossless_settle: AtomicBool::new(false),
            cursor_shape_enabled: AtomicBool::new(false),
            text_focus_enabled: AtomicBool::new(false),
            text_focus_gen: AtomicU64::new(0),
            text_focus_pointer: Mutex::new(TextFocusPointerState::default()),
            user_wants_audio: AtomicBool::new(false),
            audio_enabled: AtomicBool::new(false),
            sent_frame_seq: AtomicU32::new(0),
            acked_frame_seq: AtomicU32::new(0),
        inflight_motion: AtomicU32::new(0),
        last_frame_pixels: AtomicU64::new(0),
        output_scale_permille: AtomicU16::new(1000),
            force_refresh: AtomicBool::new(false),
            display_reconcile_epoch: AtomicU64::new(0),
            display_commit_lock: Arc::new(Mutex::new(())),
            screen_locked: AtomicBool::new(false),
            last_capture_err_ms: AtomicU64::new(0),
            last_input_wake_ms: AtomicU64::new(0),
            capture_shot_inflight: Arc::new(AtomicUsize::new(0)),
            wake_notify: Notify::new(),
            auth_dialog_wake: Notify::new(),
            abr: Mutex::new(AbrController::new()),
        });
        let file_state = Arc::new(Mutex::new(SessionFileState::new()));
        let mut clipboard_image_rx = ActiveClipboardImageRx::default();
        let (term_tx, _term_rx) = mpsc::channel(8);
        let term_state = SessionTerminalState::new(term_tx, SessionMode::Control);
        let active_downloads: Arc<Mutex<HashMap<String, DownloadFlowState>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let (ctrl_tx, mut ctrl_rx) = mpsc::unbounded_channel();
        let (bulk_tx, _bulk_rx) = mpsc::unbounded_channel();
        let (workbench_tx, _workbench_rx) = mpsc::unbounded_channel();
        let (display_tx, mut display_rx) = mpsc::unbounded_channel();
        let mut control_tasks = JoinSet::new();
        let (_stop_tx, stop_rx) = watch::channel(false);

        // Start an upload while unlocked, then lock the OS before FileEnd arrives.
        assert!(handle_session_control(
            "sess-lock-gate",
            SessionMode::Control,
            Permissions::default(),
            DirectControlMsg::FileOffer {
                id: "up-lock-1".to_string(),
                name: "payload.bin".to_string(),
                size: 4,
                target_dir: None,
                offset: None,
            },
            &video_state,
            &file_state,
            &term_state,
            &mut clipboard_image_rx,
            &active_downloads,
            &ctrl_tx,
            &bulk_tx,
            &workbench_tx,
            &display_tx,
            &mut control_tasks,
            &stop_rx,
            &state,
        ));
        file_state
            .lock()
            .unwrap()
            .write_chunk("up-lock-1", 0, b"1234")
            .unwrap();

        state.screen_lock.set_simulated_locked(true);

        // FileEnd while locked must cancel the upload and emit FileCancel.
        assert!(handle_session_control(
            "sess-lock-gate",
            SessionMode::Control,
            Permissions::default(),
            DirectControlMsg::FileEnd {
                id: "up-lock-1".to_string(),
            },
            &video_state,
            &file_state,
            &term_state,
            &mut clipboard_image_rx,
            &active_downloads,
            &ctrl_tx,
            &bulk_tx,
            &workbench_tx,
            &display_tx,
            &mut control_tasks,
            &stop_rx,
            &state,
        ));
        let mut saw_file_cancel = false;
        while let Ok(item) = ctrl_rx.try_recv() {
            if let CtrlOutboundItem::Frame {
                channel: CHAN_CONTROL,
                payload,
            } = item
            {
                if let Ok(DirectControlMsg::FileCancel { id, reason }) =
                    decode_json_slice::<DirectControlMsg>(&payload)
                {
                    if id == "up-lock-1" && reason.contains("locked") {
                        saw_file_cancel = true;
                    }
                }
            }
        }
        assert!(saw_file_cancel, "FileEnd while locked must send FileCancel");
        assert!(
            !dl_dir.join("payload.bin").exists(),
            "FileEnd while locked must not finalize uploaded file"
        );

        // SpecialAction::TaskManager is ignored while locked; CtrlAltDel is allowed.
        handle_session_control(
            "sess-lock-gate",
            SessionMode::Control,
            Permissions::default(),
            DirectControlMsg::Special {
                action: SpecialAction::TaskManager,
            },
            &video_state,
            &file_state,
            &term_state,
            &mut clipboard_image_rx,
            &active_downloads,
            &ctrl_tx,
            &bulk_tx,
            &workbench_tx,
            &display_tx,
            &mut control_tasks,
            &stop_rx,
            &state,
        );
        handle_session_control(
            "sess-lock-gate",
            SessionMode::Control,
            Permissions::default(),
            DirectControlMsg::Special {
                action: SpecialAction::CtrlAltDel,
            },
            &video_state,
            &file_state,
            &term_state,
            &mut clipboard_image_rx,
            &active_downloads,
            &ctrl_tx,
            &bulk_tx,
            &workbench_tx,
            &display_tx,
            &mut control_tasks,
            &stop_rx,
            &state,
        );
        let ops = state.recorded_input_ops();
        assert_eq!(ops.len(), 1);
        assert!(matches!(
            ops[0],
            RecordedInputOp::Special {
                action: SpecialAction::CtrlAltDel
            }
        ));

        // SelectDisplay and VirtualDisplay remain allowed while locked in Control mode,
        // while SelectDisplay is rejected for File/Terminal modes.
        handle_session_control(
            "sess-lock-gate",
            SessionMode::Control,
            Permissions::default(),
            DirectControlMsg::SelectDisplay {
                display_id: "primary".to_string(),
            },
            &video_state,
            &file_state,
            &term_state,
            &mut clipboard_image_rx,
            &active_downloads,
            &ctrl_tx,
            &bulk_tx,
            &workbench_tx,
            &display_tx,
            &mut control_tasks,
            &stop_rx,
            &state,
        );
        assert!(matches!(
            display_rx.try_recv(),
            Ok(DisplayTask::SelectDisplay { .. })
        ));
        handle_session_control(
            "sess-lock-gate",
            SessionMode::Control,
            Permissions::default(),
            DirectControlMsg::VirtualDisplay {
                action: VirtualDisplayAction::Ensure,
                width: None,
                height: None,
                scale_factor: None,
                preset: Some(VirtualDisplayPreset::Auto),
                clarity: None,
            },
            &video_state,
            &file_state,
            &term_state,
            &mut clipboard_image_rx,
            &active_downloads,
            &ctrl_tx,
            &bulk_tx,
            &workbench_tx,
            &display_tx,
            &mut control_tasks,
            &stop_rx,
            &state,
        );
        assert!(matches!(
            display_rx.try_recv(),
            Ok(DisplayTask::VirtualDisplay { .. })
        ));
        state.screen_lock.set_simulated_locked(false);
        handle_session_control(
            "sess-lock-gate",
            SessionMode::File,
            Permissions::default(),
            DirectControlMsg::SelectDisplay {
                display_id: "primary".to_string(),
            },
            &video_state,
            &file_state,
            &term_state,
            &mut clipboard_image_rx,
            &active_downloads,
            &ctrl_tx,
            &bulk_tx,
            &workbench_tx,
            &display_tx,
            &mut control_tasks,
            &stop_rx,
            &state,
        );
        assert!(display_rx.try_recv().is_err());

        state.shutdown();
        let _ = std::fs::remove_dir_all(&dl_dir);
    }

    #[tokio::test]
    async fn sync_macos_dock_autohide_engages_for_snug_session_and_restores_on_physical_or_shutdown()
    {
        let cfg = HostServerConfig {
            bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
            fake_capture: true,
            fake_vdd: false,
            fake_snug_companion: true,
            ..Default::default()
        };
        let state = start_host_server(cfg).expect("start host server");
        state.capture.upsert_virtual_display(DisplayInfo {
            id: "cg-10".to_string(),
            name: "Snug 手机屏".to_string(),
            x: 1280,
            y: 0,
            width: 1320,
            height: 2868,
            scale_factor: 3.0,
            primary: false,
            is_virtual: Some(true),
            preset: Some(VirtualDisplayPreset::Phone),
        });
        state.refresh_displays_blocking();

        let (ctrl_tx, _ctrl_rx) = mpsc::unbounded_channel();
        let (kick_tx, _kick_rx) = watch::channel(false);
        state.upsert_session_record(
            ActiveHostSession {
                session_id: "sess-dock".to_string(),
                controller: HelloClientInfo {
                    id: "c-dock".to_string(),
                    name: "iPhone".to_string(),
                    platform: Platform::Ios,
                    host_fingerprint: None,
                },
                remote_addr: "127.0.0.1:50000".to_string(),
                mode: SessionMode::Control,
                started_at: 1,
                state: "connected".to_string(),
            },
            ctrl_tx,
            kick_tx,
            true,
            Permissions::default(),
            "synthetic-0".to_string(),
            false,
            None,
            None,
            SessionAuthKind::TempPassword,
            false,
            false,
        );

        // 1. Viewing physical display does not engage Dock autohide.
        assert!(state.snug_writer.path().is_none());
        state.sync_snug_observation();
        assert_eq!(state.dock_autohide.test_snapshot(), (None, false, vec![]));
        assert!(!state.virtual_display.is_taskbar_guard_engaged());

        // 2. Switching active display to Snug virtual display engages Dock autohide.
        state.set_session_active_display("sess-dock", "cg-10".to_string());
        state.sync_snug_observation();
        assert_eq!(
            state.dock_autohide.test_snapshot(),
            (Some(false), true, vec![true])
        );
        assert!(state.virtual_display.is_taskbar_guard_engaged());

        // 3. Switching back to physical display restores Dock autohide to false.
        state.set_session_active_display("sess-dock", "synthetic-0".to_string());
        state.sync_snug_observation();
        assert_eq!(
            state.dock_autohide.test_snapshot(),
            (None, false, vec![true, false])
        );
        assert!(!state.virtual_display.is_taskbar_guard_engaged());

        // 4. Re-engaging on Snug and then shutting down restores Dock autohide to false.
        state.set_session_active_display("sess-dock", "cg-10".to_string());
        state.sync_snug_observation();
        assert_eq!(
            state.dock_autohide.test_snapshot(),
            (Some(false), true, vec![true, false, true])
        );
        assert!(state.virtual_display.is_taskbar_guard_engaged());
        state.shutdown();
        assert_eq!(
            state.dock_autohide.test_snapshot(),
            (None, false, vec![true, false, true, false])
        );
        assert!(!state.virtual_display.is_taskbar_guard_engaged());
    }

    #[tokio::test]
    async fn sync_macos_dock_autohide_survives_transient_snug_display_id_swap() {
        let cfg = HostServerConfig {
            bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
            fake_capture: true,
            fake_vdd: false,
            fake_snug_companion: true,
            ..Default::default()
        };
        let state = start_host_server(cfg).expect("start host server");
        let snug_10 = DisplayInfo {
            id: "cg-10".to_string(),
            name: "Snug 手机屏".to_string(),
            x: 1280,
            y: 0,
            width: 1320,
            height: 2868,
            scale_factor: 3.0,
            primary: false,
            is_virtual: Some(true),
            preset: Some(VirtualDisplayPreset::Phone),
        };
        state.capture.upsert_virtual_display(snug_10);
        state.refresh_displays_blocking();

        let (ctrl_tx, _ctrl_rx) = mpsc::unbounded_channel();
        let (kick_tx, _kick_rx) = watch::channel(false);
        state.upsert_session_record(
            ActiveHostSession {
                session_id: "sess-swap".to_string(),
                controller: HelloClientInfo {
                    id: "c-swap".to_string(),
                    name: "iPhone".to_string(),
                    platform: Platform::Ios,
                    host_fingerprint: None,
                },
                remote_addr: "127.0.0.1:50001".to_string(),
                mode: SessionMode::Control,
                started_at: 1,
                state: "connected".to_string(),
            },
            ctrl_tx,
            kick_tx,
            true,
            Permissions::default(),
            "cg-10".to_string(),
            true,
            None,
            None,
            SessionAuthKind::TempPassword,
            false,
            false,
        );
        state.sync_snug_observation();
        assert_eq!(
            state.dock_autohide.test_snapshot(),
            (Some(false), true, vec![true])
        );

        // Simulate Snug replacing cg-10 with cg-11 in cached_displays before set_session_active_display("cg-11").
        state.capture.remove_virtual_display("cg-10");
        state.capture.upsert_virtual_display(DisplayInfo {
            id: "cg-11".to_string(),
            name: "Snug 手机屏".to_string(),
            x: 1280,
            y: 0,
            width: 1640,
            height: 2360,
            scale_factor: 2.0,
            primary: false,
            is_virtual: Some(true),
            preset: Some(VirtualDisplayPreset::Tablet),
        });
        state.refresh_displays_blocking();
        state.sync_snug_observation();
        assert_eq!(
            state.dock_autohide.test_snapshot(),
            (Some(false), true, vec![true]),
            "transient Snug cg-10 -> cg-11 swap must keep Dock autohide continuously engaged without bounce"
        );

        state.set_session_active_display("sess-swap", "cg-11".to_string());
        state.sync_snug_observation();
        assert_eq!(
            state.dock_autohide.test_snapshot(),
            (Some(false), true, vec![true])
        );

        cleanup_session("sess-swap", false, true, &state);
        state.capture.remove_virtual_display("cg-11");
        state.refresh_displays_blocking();
        state.sync_snug_observation();
        assert_eq!(
            state.dock_autohide.test_snapshot(),
            (None, false, vec![true, false])
        );
        state.shutdown();
    }

    #[tokio::test]
    async fn sync_macos_dock_autohide_retries_after_unlock_when_restore_fails_locked() {
        let cfg = HostServerConfig {
            bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
            fake_capture: true,
            fake_vdd: false,
            fake_snug_companion: true,
            fake_windows: true,
            ..Default::default()
        };
        let state = start_host_server(cfg).expect("start host server");
        state.capture.upsert_virtual_display(DisplayInfo {
            id: "cg-10".to_string(),
            name: "Snug 手机屏".to_string(),
            x: 1280,
            y: 0,
            width: 1320,
            height: 2868,
            scale_factor: 3.0,
            primary: false,
            is_virtual: Some(true),
            preset: Some(VirtualDisplayPreset::Phone),
        });
        state.refresh_displays_blocking();

        let (ctrl_tx, _ctrl_rx) = mpsc::unbounded_channel();
        let (kick_tx, _kick_rx) = watch::channel(false);
        state.upsert_session_record(
            ActiveHostSession {
                session_id: "sess-lock-retry".to_string(),
                controller: HelloClientInfo {
                    id: "c-retry".to_string(),
                    name: "iPhone".to_string(),
                    platform: Platform::Ios,
                    host_fingerprint: None,
                },
                remote_addr: "127.0.0.1:50002".to_string(),
                mode: SessionMode::Control,
                started_at: 1,
                state: "connected".to_string(),
            },
            ctrl_tx,
            kick_tx,
            true,
            Permissions::default(),
            "cg-10".to_string(),
            true,
            None,
            None,
            SessionAuthKind::TempPassword,
            false,
            false,
        );
        state.sync_macos_dock_autohide();
        assert!(state.dock_autohide.test_snapshot().1);

        // Simulate lock + failed Dock restore during disconnect (cleanup_session syncs at 8097 and 8169).
        state.screen_lock.set_simulated_locked(true);
        state.dock_autohide.test_set_fail_next_set_false(2);
        cleanup_session("sess-lock-retry", false, true, &state);
        assert!(state.dock_autohide.has_pending_restore());
        assert!(state.dock_restore_retry_running.load(Ordering::Acquire));

        // Unlock and wait for the background retry task to restore Dock autohide to false.
        state.screen_lock.set_simulated_locked(false);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        while state.dock_autohide.has_pending_restore()
            && tokio::time::Instant::now() < deadline
        {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(
            !state.dock_autohide.has_pending_restore(),
            "retry task must restore Dock autohide after unlock"
        );
        assert_eq!(state.dock_autohide.test_snapshot(), (None, false, vec![true, false]));

        tokio::task::yield_now().await;
        let retry_clear_deadline = tokio::time::Instant::now() + Duration::from_millis(500);
        while state.dock_restore_retry_running.load(Ordering::Acquire)
            && tokio::time::Instant::now() < retry_clear_deadline
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(!state.dock_restore_retry_running.load(Ordering::Acquire));
        state.shutdown();
    }

    #[tokio::test]
    async fn snug_defers_while_locked_and_attaches_on_unlock() {
        let cfg = HostServerConfig {
            bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
            fake_capture: true,
            fake_vdd: false,
            fake_snug_companion: true,
            fake_windows: true,
            ..Default::default()
        };
        let state = start_host_server(cfg).expect("start host server");
        state
            .defer_windows_vd_on_lock_override
            .store(true, Ordering::Release);
        state.screen_lock.set_simulated_locked(true);
        state.capture.upsert_virtual_display(DisplayInfo {
            id: "cg-10".to_string(),
            name: "Snug 手机屏".to_string(),
            x: 1280,
            y: 0,
            width: 1320,
            height: 2868,
            scale_factor: 3.0,
            primary: false,
            is_virtual: Some(true),
            preset: Some(VirtualDisplayPreset::Phone),
        });
        let displays = state.refresh_displays_blocking();

        // 1. Startup initial display selection stays on primary physical display while locked.
        let init_locked = select_initial_display_id(&InitialDisplaySelectInput {
            is_control: true,
            is_locked: true,
            defer_virtual_on_lock: false,
            wants_virtual_display: true,
            transferred_vd_id: Some("cg-10"),
            displays: &displays,
            vp_phys: (1179, 2556, 3.0),
        });
        assert_eq!(init_locked, "synthetic-0");

        let init_unlocked = select_initial_display_id(&InitialDisplaySelectInput {
            is_control: true,
            is_locked: false,
            defer_virtual_on_lock: false,
            wants_virtual_display: true,
            transferred_vd_id: None,
            displays: &displays,
            vp_phys: (1179, 2556, 3.0),
        });
        assert_eq!(init_unlocked, "cg-10");

        // 2. DisplayTask::ReconcileViewport and VirtualDisplay(Ensure) defer Snug while locked.
        let started_long_ago = Instant::now()
            .checked_sub(Duration::from_secs(30))
            .unwrap_or_else(Instant::now);
        let video_state = Arc::new(SessionVideoState {
            session_id: "sess-snug-lock".to_string(),
            peer_ip: "127.0.0.1".to_string(),
            client_platform: Platform::Macos,
            session_mode: SessionMode::Control,
            permissions: Permissions::default(),
            active_display_id: RwLock::new("synthetic-0".to_string()),
            active_is_virtual: AtomicBool::new(false),
            last_announced_displays: Mutex::new(displays.clone()),
            user_selected_display: AtomicBool::new(false),
            wants_virtual_display: AtomicBool::new(true),
            snug_switched: AtomicBool::new(false),
            last_snug_companion: AtomicBool::new(true),
            session_started_at: started_long_ago,
            controller_viewport: Mutex::new(Some(ClientViewport {
                width: 393,
                height: 852,
                scale_factor: 3.0,
            })),
            user_overrode_quality: AtomicBool::new(false),
            can_control: true,
            can_terminal: true,
            quality: RwLock::new(state.config.read().unwrap().quality.clone()),
            tiled_codec: AtomicBool::new(false),
        h264_codec: AtomicBool::new(false),
            max_inflight: AtomicU32::new(MAX_INFLIGHT_VIDEO_FRAMES as u32),
            lossless_settle: AtomicBool::new(false),
            cursor_shape_enabled: AtomicBool::new(false),
            text_focus_enabled: AtomicBool::new(false),
            text_focus_gen: AtomicU64::new(0),
            text_focus_pointer: Mutex::new(TextFocusPointerState::default()),
            user_wants_audio: AtomicBool::new(false),
            audio_enabled: AtomicBool::new(false),
            sent_frame_seq: AtomicU32::new(0),
            acked_frame_seq: AtomicU32::new(0),
        inflight_motion: AtomicU32::new(0),
        last_frame_pixels: AtomicU64::new(0),
        output_scale_permille: AtomicU16::new(1000),
            force_refresh: AtomicBool::new(false),
            display_reconcile_epoch: AtomicU64::new(0),
            display_commit_lock: Arc::new(Mutex::new(())),
            screen_locked: AtomicBool::new(true),
            last_capture_err_ms: AtomicU64::new(0),
            last_input_wake_ms: AtomicU64::new(0),
            capture_shot_inflight: Arc::new(AtomicUsize::new(0)),
            wake_notify: Notify::new(),
            auth_dialog_wake: Notify::new(),
            abr: Mutex::new(AbrController::new()),
        });
        let (ctrl_tx, mut ctrl_rx) = mpsc::unbounded_channel();
        let (_stop_tx, stop_rx) = watch::channel(false);

        let drain_msgs =
            |rx: &mut mpsc::UnboundedReceiver<CtrlOutboundItem>| -> Vec<DirectControlMsg> {
                let mut out = Vec::new();
                while let Ok(item) = rx.try_recv() {
                    if let CtrlOutboundItem::Frame {
                        channel: CHAN_CONTROL,
                        payload,
                    } = item
                    {
                        out.push(decode_json_slice(&payload).expect("decode DirectControlMsg"));
                    }
                }
                out
            };

        execute_display_task(
            "sess-snug-lock",
            DisplayTask::ReconcileViewport,
            &video_state,
            &ctrl_tx,
            &state,
            &stop_rx,
        )
        .await;
        execute_display_task(
            "sess-snug-lock",
            DisplayTask::VirtualDisplay {
                action: VirtualDisplayAction::Ensure,
                width: Some(393),
                height: Some(852),
                scale_factor: Some(3.0),
                preset: Some(VirtualDisplayPreset::Phone),
                clarity: None,
            },
            &video_state,
            &ctrl_tx,
            &state,
            &stop_rx,
        )
        .await;
        assert_eq!(*video_state.active_display_id.read().unwrap(), "synthetic-0");
        assert!(!video_state.snug_switched.load(Ordering::Acquire));
        assert!(
            drain_msgs(&mut ctrl_rx).is_empty(),
            "locked ReconcileViewport / VirtualDisplay(Ensure) must not switch display or emit error Notice"
        );

        // 3. display_poll_task tick stays on synthetic-0 while locked, then attaches cg-10 upon unlock.
        let file_state = Arc::new(Mutex::new(SessionFileState::new()));
        let (term_tx, _term_rx) = mpsc::channel(8);
        let term_state = SessionTerminalState::new(term_tx, SessionMode::Control);
        let active_downloads = Arc::new(Mutex::new(HashMap::new()));
        let mut tracker = DisplayPollLoopTracker {
            prev_poll_locked: true,
            unlocked_attach_until: None,
            last_can_unlock: true,
            last_requires_service: None,
            last_virtual_ids: vec!["cg-10".to_string()],
            auth_dialog_tracker: Arc::new(Mutex::new(SessionAuthDialogTracker::default())),
        };
        let poll_ctx = DisplayPollSessionCtx {
            state: &state,
            video_state: &video_state,
            ctrl_tx: &ctrl_tx,
            display_tx: None,
            term_state: &term_state,
            file_state: &file_state,
            active_downloads: &active_downloads,
            can_poll_auth_dialog: false,
            defer_virtual_on_lock: false,
        };

        run_display_poll_tick(&poll_ctx, &mut tracker).await;
        assert_eq!(*video_state.active_display_id.read().unwrap(), "synthetic-0");
        assert!(!video_state.snug_switched.load(Ordering::Acquire));
        assert!(tracker.unlocked_attach_until.is_none());

        // Simulate unlock (including UnlockOs updating screen_locked before poll tick runs).
        state.screen_lock.set_simulated_locked(false);
        video_state.screen_locked.store(false, Ordering::Release);
        run_display_poll_tick(&poll_ctx, &mut tracker).await;

        assert!(tracker.unlocked_attach_until.is_some());
        assert_eq!(*video_state.active_display_id.read().unwrap(), "cg-10");
        assert!(video_state.snug_switched.load(Ordering::Acquire));
        let msgs_unlock = drain_msgs(&mut ctrl_rx);
        assert!(msgs_unlock.iter().any(|m| matches!(
            m,
            DirectControlMsg::DisplayChanged { active_display_id, .. } if active_display_id == "cg-10"
        )));

        state.shutdown();
    }

    #[tokio::test]
    async fn snug_mid_session_lock_falls_back_to_primary_and_reattaches_on_unlock() {
        let cfg = HostServerConfig {
            bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
            fake_capture: true,
            fake_vdd: false,
            fake_snug_companion: true,
            fake_windows: true,
            ..Default::default()
        };
        let state = start_host_server(cfg).expect("start host server");
        state.capture.upsert_virtual_display(DisplayInfo {
            id: "cg-10".to_string(),
            name: "Snug 手机屏".to_string(),
            x: 1280,
            y: 0,
            width: 1320,
            height: 2868,
            scale_factor: 3.0,
            primary: false,
            is_virtual: Some(true),
            preset: Some(VirtualDisplayPreset::Phone),
        });
        let displays = state.refresh_displays_blocking();

        let video_state = Arc::new(SessionVideoState {
            session_id: "sess-mid-lock".to_string(),
            peer_ip: "127.0.0.1".to_string(),
            client_platform: Platform::Macos,
            session_mode: SessionMode::Control,
            permissions: Permissions::default(),
            active_display_id: RwLock::new("cg-10".to_string()),
            active_is_virtual: AtomicBool::new(true),
            last_announced_displays: Mutex::new(displays),
            user_selected_display: AtomicBool::new(false),
            wants_virtual_display: AtomicBool::new(true),
            snug_switched: AtomicBool::new(true),
            last_snug_companion: AtomicBool::new(true),
            session_started_at: Instant::now(),
            controller_viewport: Mutex::new(Some(ClientViewport {
                width: 393,
                height: 852,
                scale_factor: 3.0,
            })),
            user_overrode_quality: AtomicBool::new(false),
            can_control: true,
            can_terminal: true,
            quality: RwLock::new(state.config.read().unwrap().quality.clone()),
            tiled_codec: AtomicBool::new(false),
        h264_codec: AtomicBool::new(false),
            max_inflight: AtomicU32::new(MAX_INFLIGHT_VIDEO_FRAMES as u32),
            lossless_settle: AtomicBool::new(false),
            cursor_shape_enabled: AtomicBool::new(false),
            text_focus_enabled: AtomicBool::new(false),
            text_focus_gen: AtomicU64::new(0),
            text_focus_pointer: Mutex::new(TextFocusPointerState::default()),
            user_wants_audio: AtomicBool::new(false),
            audio_enabled: AtomicBool::new(false),
            sent_frame_seq: AtomicU32::new(0),
            acked_frame_seq: AtomicU32::new(0),
        inflight_motion: AtomicU32::new(0),
        last_frame_pixels: AtomicU64::new(0),
        output_scale_permille: AtomicU16::new(1000),
            force_refresh: AtomicBool::new(false),
            display_reconcile_epoch: AtomicU64::new(0),
            display_commit_lock: Arc::new(Mutex::new(())),
            screen_locked: AtomicBool::new(false),
            last_capture_err_ms: AtomicU64::new(0),
            last_input_wake_ms: AtomicU64::new(0),
            capture_shot_inflight: Arc::new(AtomicUsize::new(0)),
            wake_notify: Notify::new(),
            auth_dialog_wake: Notify::new(),
            abr: Mutex::new(AbrController::new()),
        });
        let (ctrl_tx, mut ctrl_rx) = mpsc::unbounded_channel();
        let file_state = Arc::new(Mutex::new(SessionFileState::new()));
        let (term_tx, _term_rx) = mpsc::channel(8);
        let term_state = SessionTerminalState::new(term_tx, SessionMode::Control);
        let active_downloads = Arc::new(Mutex::new(HashMap::new()));
        let mut tracker = DisplayPollLoopTracker {
            prev_poll_locked: false,
            unlocked_attach_until: None,
            last_can_unlock: true,
            last_requires_service: None,
            last_virtual_ids: vec!["cg-10".to_string()],
            auth_dialog_tracker: Arc::new(Mutex::new(SessionAuthDialogTracker::default())),
        };
        let poll_ctx = DisplayPollSessionCtx {
            state: &state,
            video_state: &video_state,
            ctrl_tx: &ctrl_tx,
            display_tx: None,
            term_state: &term_state,
            file_state: &file_state,
            active_downloads: &active_downloads,
            can_poll_auth_dialog: false,
            defer_virtual_on_lock: false,
        };

        // 1. Mid-session lock while on Snug (!user_selected) falls back to primary and resets snug_switched.
        state.screen_lock.set_simulated_locked(true);
        run_display_poll_tick(&poll_ctx, &mut tracker).await;
        assert_eq!(*video_state.active_display_id.read().unwrap(), "synthetic-0");
        assert!(!video_state.active_is_virtual.load(Ordering::Acquire));
        assert!(!video_state.snug_switched.load(Ordering::Acquire));

        let mut saw_primary_switch = false;
        while let Ok(item) = ctrl_rx.try_recv() {
            if let CtrlOutboundItem::Frame {
                channel: CHAN_CONTROL,
                payload,
            } = item
            {
                if let Ok(DirectControlMsg::DisplayChanged {
                    active_display_id, ..
                }) = decode_json_slice::<DirectControlMsg>(&payload)
                {
                    if active_display_id == "synthetic-0" {
                        saw_primary_switch = true;
                    }
                }
            }
        }
        assert!(
            saw_primary_switch,
            "mid-session lock on Snug must emit DisplayChanged to primary display"
        );

        // 2. Subsequent unlock re-attaches Snug display.
        state.screen_lock.set_simulated_locked(false);
        run_display_poll_tick(&poll_ctx, &mut tracker).await;
        assert_eq!(*video_state.active_display_id.read().unwrap(), "cg-10");
        assert!(video_state.active_is_virtual.load(Ordering::Acquire));
        assert!(video_state.snug_switched.load(Ordering::Acquire));

        // 3. Explicit user_selected_display is preserved if locked mid-session.
        video_state
            .user_selected_display
            .store(true, Ordering::Release);
        state.screen_lock.set_simulated_locked(true);
        run_display_poll_tick(&poll_ctx, &mut tracker).await;
        assert_eq!(*video_state.active_display_id.read().unwrap(), "cg-10");

        state.shutdown();
    }

    #[tokio::test]
    async fn virtual_display_mid_session_lock_and_locked_resume_fall_back_to_primary_and_reattach_on_unlock() {
        let cfg = HostServerConfig {
            bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
            fake_capture: true,
            fake_vdd: true,
            fake_snug_companion: false,
            fake_windows: true,
            ..Default::default()
        };
        let state = start_host_server(cfg).expect("start host server");
        let session_id = "sess-vdd-lock";
        let vd = state
            .virtual_display
            .ensure_for_session(
                session_id,
                Some(VirtualDisplayPreset::Phone),
                Some(1179),
                Some(2556),
                Some(3.0),
            )
            .expect("create simulated virtual display");
        assert_eq!(vd.id, "vdd-1");
        assert!(!vd.primary);
        assert_eq!(vd.is_virtual, Some(true));
        assert!(!is_snug_display(&vd));

        let displays = state.refresh_displays_blocking();

        // Locked resume with transferred_vd_id falls back to primary physical display.
        let init_locked = select_initial_display_id(&InitialDisplaySelectInput {
            is_control: true,
            is_locked: true,
            defer_virtual_on_lock: true,
            wants_virtual_display: true,
            transferred_vd_id: Some("vdd-1"),
            displays: &displays,
            vp_phys: (1179, 2556, 3.0),
        });
        assert_eq!(init_locked, "synthetic-0");

        let video_state = Arc::new(SessionVideoState {
            session_id: session_id.to_string(),
            peer_ip: "127.0.0.1".to_string(),
            client_platform: Platform::Macos,
            session_mode: SessionMode::Control,
            permissions: Permissions::default(),
            active_display_id: RwLock::new("vdd-1".to_string()),
            active_is_virtual: AtomicBool::new(true),
            last_announced_displays: Mutex::new(displays),
            user_selected_display: AtomicBool::new(false),
            wants_virtual_display: AtomicBool::new(true),
            snug_switched: AtomicBool::new(false),
            last_snug_companion: AtomicBool::new(false),
            session_started_at: Instant::now(),
            controller_viewport: Mutex::new(Some(ClientViewport {
                width: 393,
                height: 852,
                scale_factor: 3.0,
            })),
            user_overrode_quality: AtomicBool::new(false),
            can_control: true,
            can_terminal: true,
            quality: RwLock::new(state.config.read().unwrap().quality.clone()),
            tiled_codec: AtomicBool::new(false),
        h264_codec: AtomicBool::new(false),
            max_inflight: AtomicU32::new(MAX_INFLIGHT_VIDEO_FRAMES as u32),
            lossless_settle: AtomicBool::new(false),
            cursor_shape_enabled: AtomicBool::new(false),
            text_focus_enabled: AtomicBool::new(false),
            text_focus_gen: AtomicU64::new(0),
            text_focus_pointer: Mutex::new(TextFocusPointerState::default()),
            user_wants_audio: AtomicBool::new(false),
            audio_enabled: AtomicBool::new(false),
            sent_frame_seq: AtomicU32::new(0),
            acked_frame_seq: AtomicU32::new(0),
        inflight_motion: AtomicU32::new(0),
        last_frame_pixels: AtomicU64::new(0),
        output_scale_permille: AtomicU16::new(1000),
            force_refresh: AtomicBool::new(false),
            display_reconcile_epoch: AtomicU64::new(0),
            display_commit_lock: Arc::new(Mutex::new(())),
            screen_locked: AtomicBool::new(false),
            last_capture_err_ms: AtomicU64::new(0),
            last_input_wake_ms: AtomicU64::new(0),
            capture_shot_inflight: Arc::new(AtomicUsize::new(0)),
            wake_notify: Notify::new(),
            auth_dialog_wake: Notify::new(),
            abr: Mutex::new(AbrController::new()),
        });
        let (ctrl_tx, mut ctrl_rx) = mpsc::unbounded_channel();
        let file_state = Arc::new(Mutex::new(SessionFileState::new()));
        let (term_tx, _term_rx) = mpsc::channel(8);
        let term_state = SessionTerminalState::new(term_tx, SessionMode::Control);
        let active_downloads = Arc::new(Mutex::new(HashMap::new()));
        let mut tracker = DisplayPollLoopTracker {
            prev_poll_locked: false,
            unlocked_attach_until: None,
            last_can_unlock: true,
            last_requires_service: None,
            last_virtual_ids: vec!["vdd-1".to_string()],
            auth_dialog_tracker: Arc::new(Mutex::new(SessionAuthDialogTracker::default())),
        };
        let poll_ctx = DisplayPollSessionCtx {
            state: &state,
            video_state: &video_state,
            ctrl_tx: &ctrl_tx,
            display_tx: None,
            term_state: &term_state,
            file_state: &file_state,
            active_downloads: &active_downloads,
            can_poll_auth_dialog: false,
            defer_virtual_on_lock: true,
        };

        let drain_display_changes =
            |rx: &mut mpsc::UnboundedReceiver<CtrlOutboundItem>| -> Vec<String> {
                let mut out = Vec::new();
                while let Ok(item) = rx.try_recv() {
                    if let CtrlOutboundItem::Frame {
                        channel: CHAN_CONTROL,
                        payload,
                    } = item
                    {
                        if let Ok(DirectControlMsg::DisplayChanged {
                            active_display_id, ..
                        }) = decode_json_slice::<DirectControlMsg>(&payload)
                        {
                            out.push(active_display_id);
                        }
                    }
                }
                out
            };

        // Mid-session lock while on vdd-1 falls back to primary physical display and emits DisplayChanged.
        state.screen_lock.set_simulated_locked(true);
        run_display_poll_tick(&poll_ctx, &mut tracker).await;
        assert_eq!(*video_state.active_display_id.read().unwrap(), "synthetic-0");
        assert!(!video_state.active_is_virtual.load(Ordering::Acquire));
        assert!(
            drain_display_changes(&mut ctrl_rx)
                .iter()
                .any(|id| id == "synthetic-0"),
            "mid-session lock on non-primary virtual display must emit DisplayChanged to primary display"
        );

        // Unlock re-attaches back to vdd-1 and emits DisplayChanged.
        state.screen_lock.set_simulated_locked(false);
        run_display_poll_tick(&poll_ctx, &mut tracker).await;
        assert_eq!(*video_state.active_display_id.read().unwrap(), "vdd-1");
        assert!(video_state.active_is_virtual.load(Ordering::Acquire));
        assert!(
            drain_display_changes(&mut ctrl_rx)
                .iter()
                .any(|id| id == "vdd-1"),
            "unlock must re-attach back to vdd-1 and emit DisplayChanged"
        );

        state.shutdown();
    }

    #[test]
    fn virtual_viewport_crop_offsets_input_and_workbench_bounds_while_preserving_virtual_union() {
        let cfg = HostServerConfig {
            bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
            fake_capture: true,
            fake_vdd: true,
            fake_windows: true,
            ..Default::default()
        };
        let state = start_host_server(cfg).expect("start host server");
        let vd = state
            .virtual_display
            .ensure_for_session("sess-crop", Some(VirtualDisplayPreset::Desktop), Some(1920), Some(1080), Some(1.0))
            .expect("create vd");
        let crop = VirtualViewportCrop {
            offset_x: 652,
            offset_y: 0,
            width: 614,
            height: 1080,
        };
        state.virtual_display.set_crop_for_test(&vd.id, Some(crop));
        let raw_displays = state.refresh_displays_blocking();

        // Advertised displays reflect cropped dimensions.
        let advertised = state.advertised_displays(&raw_displays);
        let adv_vd = advertised.iter().find(|d| d.id == vd.id).unwrap();
        assert_eq!((adv_vd.width, adv_vd.height), (614, 1080));

        // Input bounds preserve full OS virtual_bounds while mapping active_bounds & clamp_bounds to crop.
        let (active_b, virt_b, clamp_b) = state.resolve_input_bounds_with_clamp(&vd.id);
        let expected_active =
            SharedHostState::apply_crop_to_display_bounds(
                DisplayBounds::from_display_info_for_platform(
                    raw_displays.iter().find(|d| d.id == vd.id).unwrap(),
                    Platform::current(),
                ),
                crop,
                1.0,
                Platform::current(),
            );
        assert_eq!(active_b, expected_active);
        assert_eq!(clamp_b, Some(expected_active));
        assert!(
            virt_b.width >= 1280 + 1920,
            "virtual_bounds must keep full uncropped OS desktop span, got {:?}",
            virt_b
        );

        let (wb_bounds, is_virt_or_cropped) = state.resolve_workbench_bounds(&vd.id, &raw_displays);
        assert_eq!(wb_bounds, expected_active);
        assert!(is_virt_or_cropped);

        state.shutdown();
    }

    #[tokio::test]
    async fn wake_display_exits_active_privacy_curtain_and_broadcasts_privacy_state() {
        let cfg = HostServerConfig {
            bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
            fake_capture: true,
            fake_vdd: true,
            fake_windows: true,
            ..Default::default()
        };
        let state = start_host_server(cfg).expect("start host server");
        let mut events_rx = state.events_tx.subscribe();
        let sid = "sess-wake-curtain";
        let (ctrl_tx, mut ctrl_rx) = mpsc::unbounded_channel();
        let (kick_tx, _kick_rx) = watch::channel(false);
        state.upsert_session_record(
            ActiveHostSession {
                session_id: sid.to_string(),
                controller: HelloClientInfo {
                    id: "c-wake".to_string(),
                    name: "test-client".to_string(),
                    platform: Platform::Ios,
                    host_fingerprint: None,
                },
                remote_addr: "127.0.0.1:0".to_string(),
                mode: SessionMode::Control,
                started_at: now_epoch_ms(),
                state: "connected".to_string(),
            },
            ctrl_tx.clone(),
            kick_tx,
            true,
            Permissions::default(),
            "primary".to_string(),
            false,
            None,
            None,
            SessionAuthKind::UnattendedCredential,
            true,
            false,
        );
        let (active, changed) = state.privacy_curtain.get().set_session(sid, true);
        assert!(active && changed);
        assert!(state.privacy_curtain.get().is_active());

        let video_state = Arc::new(SessionVideoState {
            session_id: sid.to_string(),
            peer_ip: "127.0.0.1".to_string(),
            client_platform: Platform::Macos,
            session_mode: SessionMode::Control,
            permissions: Permissions::default(),
            active_display_id: RwLock::new("primary".to_string()),
            active_is_virtual: AtomicBool::new(false),
            last_announced_displays: Mutex::new(state.cached_displays()),
            user_selected_display: AtomicBool::new(false),
            wants_virtual_display: AtomicBool::new(false),
            snug_switched: AtomicBool::new(false),
            last_snug_companion: AtomicBool::new(false),
            session_started_at: Instant::now(),
            controller_viewport: Mutex::new(None),
            user_overrode_quality: AtomicBool::new(false),
            can_control: true,
            can_terminal: true,
            quality: RwLock::new(state.config.read().unwrap().quality.clone()),
            tiled_codec: AtomicBool::new(false),
        h264_codec: AtomicBool::new(false),
            max_inflight: AtomicU32::new(MAX_INFLIGHT_VIDEO_FRAMES as u32),
            lossless_settle: AtomicBool::new(false),
            cursor_shape_enabled: AtomicBool::new(false),
            text_focus_enabled: AtomicBool::new(false),
            text_focus_gen: AtomicU64::new(0),
            text_focus_pointer: Mutex::new(TextFocusPointerState::default()),
            user_wants_audio: AtomicBool::new(false),
            audio_enabled: AtomicBool::new(false),
            sent_frame_seq: AtomicU32::new(0),
            acked_frame_seq: AtomicU32::new(0),
        inflight_motion: AtomicU32::new(0),
        last_frame_pixels: AtomicU64::new(0),
        output_scale_permille: AtomicU16::new(1000),
            force_refresh: AtomicBool::new(false),
            display_reconcile_epoch: AtomicU64::new(0),
            display_commit_lock: Arc::new(Mutex::new(())),
            screen_locked: AtomicBool::new(false),
            last_capture_err_ms: AtomicU64::new(0),
            last_input_wake_ms: AtomicU64::new(0),
            capture_shot_inflight: Arc::new(AtomicUsize::new(0)),
            wake_notify: Notify::new(),
            auth_dialog_wake: Notify::new(),
            abr: Mutex::new(AbrController::new()),
        });
        let file_state = Arc::new(Mutex::new(SessionFileState::new()));
        let mut clipboard_image_rx = ActiveClipboardImageRx::default();
        let (term_tx, _term_rx) = mpsc::channel(8);
        let term_state = SessionTerminalState::new(term_tx, SessionMode::Control);
        let active_downloads: Arc<Mutex<HashMap<String, DownloadFlowState>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let (bulk_tx, _bulk_rx) = mpsc::unbounded_channel();
        let (workbench_tx, _workbench_rx) = mpsc::unbounded_channel();
        let (display_tx, _display_rx) = mpsc::unbounded_channel();
        let mut control_tasks = JoinSet::new();
        let (_stop_tx, stop_rx) = watch::channel(false);

        handle_session_control(
            sid,
            SessionMode::Control,
            Permissions::default(),
            DirectControlMsg::WakeDisplay,
            &video_state,
            &file_state,
            &term_state,
            &mut clipboard_image_rx,
            &active_downloads,
            &ctrl_tx,
            &bulk_tx,
            &workbench_tx,
            &display_tx,
            &mut control_tasks,
            &stop_rx,
            &state,
        );
        while let Some(res) = control_tasks.join_next().await {
            res.expect("wake display task");
        }

        assert!(
            !state.privacy_curtain.get().is_active(),
            "WakeDisplay must exit active privacy curtain"
        );
        let mut saw_privacy_false = false;
        while let Ok(item) = ctrl_rx.try_recv() {
            if let CtrlOutboundItem::Frame {
                channel: CHAN_CONTROL,
                payload,
            } = item
            {
                if matches!(
                    decode_json_slice::<DirectControlMsg>(&payload),
                    Ok(DirectControlMsg::PrivacyState { enabled: false })
                ) {
                    saw_privacy_false = true;
                }
            }
        }
        assert!(
            saw_privacy_false,
            "WakeDisplay must broadcast DirectControlMsg::PrivacyState {{ enabled: false }}"
        );
        let mut saw_event_false = false;
        while let Ok(ev) = events_rx.try_recv() {
            if matches!(ev, HostRuntimeEvent::PrivacyCurtainChanged { enabled: false }) {
                saw_event_false = true;
            }
        }
        assert!(
            saw_event_false,
            "WakeDisplay must emit HostRuntimeEvent::PrivacyCurtainChanged {{ enabled: false }}"
        );

        state.shutdown();
    }

    #[tokio::test]
    async fn privacy_curtain_activation_failure_rolls_back_and_sends_notice() {
        let diag_dir = std::env::temp_dir().join(format!(
            "iwr-host-curtain-fail-diag-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&diag_dir);
        let diag_path = diag_dir.join("host-diagnostics.log");

        let cfg = HostServerConfig {
            bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
            fake_capture: true,
            fake_vdd: true,
            fake_windows: true,
            diag_log_path: Some(diag_path.clone()),
            ..Default::default()
        };
        let state = start_host_server(cfg).expect("start host server");
        state.privacy_curtain.get().set_simulated_apply_fail(true);

        let sid = "sess-curtain-fail";
        let (ctrl_tx, mut ctrl_rx) = mpsc::unbounded_channel();
        let (kick_tx, _kick_rx) = watch::channel(false);
        state.upsert_session_record(
            ActiveHostSession {
                session_id: sid.to_string(),
                controller: HelloClientInfo {
                    id: "c-fail".to_string(),
                    name: "test-client".to_string(),
                    platform: Platform::Ios,
                    host_fingerprint: None,
                },
                remote_addr: "127.0.0.1:0".to_string(),
                mode: SessionMode::Control,
                started_at: now_epoch_ms(),
                state: "connected".to_string(),
            },
            ctrl_tx.clone(),
            kick_tx,
            true,
            Permissions::default(),
            "primary".to_string(),
            false,
            None,
            None,
            SessionAuthKind::UnattendedCredential,
            false,
            false,
        );

        let video_state = Arc::new(SessionVideoState {
            session_id: sid.to_string(),
            peer_ip: "127.0.0.1".to_string(),
            client_platform: Platform::Ios,
            session_mode: SessionMode::Control,
            permissions: Permissions::default(),
            active_display_id: RwLock::new("primary".to_string()),
            active_is_virtual: AtomicBool::new(false),
            last_announced_displays: Mutex::new(state.cached_displays()),
            user_selected_display: AtomicBool::new(false),
            wants_virtual_display: AtomicBool::new(false),
            snug_switched: AtomicBool::new(false),
            last_snug_companion: AtomicBool::new(false),
            session_started_at: Instant::now(),
            controller_viewport: Mutex::new(None),
            user_overrode_quality: AtomicBool::new(false),
            can_control: true,
            can_terminal: true,
            quality: RwLock::new(state.config.read().unwrap().quality.clone()),
            tiled_codec: AtomicBool::new(false),
            h264_codec: AtomicBool::new(false),
            max_inflight: AtomicU32::new(MAX_INFLIGHT_VIDEO_FRAMES as u32),
            lossless_settle: AtomicBool::new(false),
            cursor_shape_enabled: AtomicBool::new(false),
            text_focus_enabled: AtomicBool::new(false),
            text_focus_gen: AtomicU64::new(0),
            text_focus_pointer: Mutex::new(TextFocusPointerState::default()),
            user_wants_audio: AtomicBool::new(false),
            audio_enabled: AtomicBool::new(false),
            sent_frame_seq: AtomicU32::new(0),
            acked_frame_seq: AtomicU32::new(0),
            inflight_motion: AtomicU32::new(0),
            last_frame_pixels: AtomicU64::new(0),
            output_scale_permille: AtomicU16::new(1000),
            force_refresh: AtomicBool::new(false),
            display_reconcile_epoch: AtomicU64::new(0),
            display_commit_lock: Arc::new(Mutex::new(())),
            screen_locked: AtomicBool::new(false),
            last_capture_err_ms: AtomicU64::new(0),
            last_input_wake_ms: AtomicU64::new(0),
            capture_shot_inflight: Arc::new(AtomicUsize::new(0)),
            wake_notify: Notify::new(),
            auth_dialog_wake: Notify::new(),
            abr: Mutex::new(AbrController::new()),
        });
        let file_state = Arc::new(Mutex::new(SessionFileState::new()));
        let mut clipboard_image_rx = ActiveClipboardImageRx::default();
        let (term_tx, _term_rx) = mpsc::channel(8);
        let term_state = SessionTerminalState::new(term_tx, SessionMode::Control);
        let active_downloads: Arc<Mutex<HashMap<String, DownloadFlowState>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let (bulk_tx, _bulk_rx) = mpsc::unbounded_channel();
        let (workbench_tx, _workbench_rx) = mpsc::unbounded_channel();
        let (display_tx, _display_rx) = mpsc::unbounded_channel();
        let mut control_tasks = JoinSet::new();
        let (_stop_tx, stop_rx) = watch::channel(false);

        handle_session_control(
            sid,
            SessionMode::Control,
            Permissions::default(),
            DirectControlMsg::PrivacyCurtain { enabled: true },
            &video_state,
            &file_state,
            &term_state,
            &mut clipboard_image_rx,
            &active_downloads,
            &ctrl_tx,
            &bulk_tx,
            &workbench_tx,
            &display_tx,
            &mut control_tasks,
            &stop_rx,
            &state,
        );
        while let Some(res) = control_tasks.join_next().await {
            res.expect("privacy curtain task");
        }

        assert!(
            !state.privacy_curtain.get().is_active(),
            "failed privacy curtain activation must roll back active state"
        );
        let mut saw_privacy_false = false;
        let mut saw_failure_notice = false;
        while let Ok(item) = ctrl_rx.try_recv() {
            if let CtrlOutboundItem::Frame {
                channel: CHAN_CONTROL,
                payload,
            } = item
            {
                match decode_json_slice::<DirectControlMsg>(&payload) {
                    Ok(DirectControlMsg::PrivacyState { enabled: false }) => {
                        saw_privacy_false = true;
                    }
                    Ok(DirectControlMsg::Notice {
                        level: NoticeLevel::Warn,
                        code,
                        text,
                    }) if code == "privacy_curtain_failed" && !text.is_empty() => {
                        saw_failure_notice = true;
                    }
                    _ => {}
                }
            }
        }
        assert!(
            saw_privacy_false,
            "failed privacy curtain request must reply with PrivacyState {{ enabled: false }}"
        );
        assert!(
            saw_failure_notice,
            "failed privacy curtain request must emit warn Notice with code privacy_curtain_failed"
        );

        let log_text = std::fs::read_to_string(&diag_path).expect("read diagnostic log");
        assert!(log_text.contains("privacy_curtain_req"));
        assert!(log_text.contains("privacy_curtain_exit"));
        assert!(log_text.contains("reason=apply_failed"));

        state.shutdown();
        let _ = std::fs::remove_dir_all(&diag_dir);
    }

    #[test]
    fn should_prefer_h264_auto_enables_with_client_cap_and_respects_explicit_fallback() {
        // Real hardware-capable capture: Auto automatically enables H.264 when client supports it.
        assert!(should_prefer_h264(true, CodecPreference::Auto, true));
        assert!(should_prefer_h264(true, CodecPreference::H264, true));
        // Client without WebCodecs H.264 capability always falls back to Tiled.
        assert!(!should_prefer_h264(false, CodecPreference::Auto, true));
        assert!(!should_prefer_h264(false, CodecPreference::H264, true));
        // Explicit Tiled (Jpeg/Png) always forces Tiled even when client supports H.264.
        assert!(!should_prefer_h264(true, CodecPreference::Jpeg, true));
        assert!(!should_prefer_h264(true, CodecPreference::Png, true));
        // Synthetic fake-capture (no hardware encoder): Auto stays on Tiled, explicit H264 works.
        assert!(!should_prefer_h264(true, CodecPreference::Auto, false));
        assert!(should_prefer_h264(true, CodecPreference::H264, false));
    }

    #[test]
    fn opt_in_snug_selection_and_reconcile_prefer_physical_for_desktop_and_fallback_when_headless() {
        // 1. Hello preference resolution: explicit flag wins; legacy None defaults to mobile-only.
        assert!(resolve_initial_wants_virtual_display(
            SessionMode::Control,
            Platform::Macos,
            Some(true),
        ));
        assert!(!resolve_initial_wants_virtual_display(
            SessionMode::Control,
            Platform::Ios,
            Some(false),
        ));
        assert!(resolve_initial_wants_virtual_display(
            SessionMode::Control,
            Platform::Ios,
            None,
        ));
        assert!(resolve_initial_wants_virtual_display(
            SessionMode::Control,
            Platform::Android,
            None,
        ));
        for desktop in [
            Platform::Macos,
            Platform::Windows,
            Platform::Linux,
            Platform::Web,
        ] {
            assert!(
                !resolve_initial_wants_virtual_display(SessionMode::Control, desktop, None),
                "legacy {desktop:?} without preferVirtualDisplay must default to physical display"
            );
        }
        assert!(!resolve_initial_wants_virtual_display(
            SessionMode::View,
            Platform::Ios,
            Some(true),
        ));
        assert!(!resolve_initial_wants_virtual_display(
            SessionMode::File,
            Platform::Ios,
            Some(true),
        ));

        let physical_primary = DisplayInfo {
            id: "cg-1".to_string(),
            name: "Built-in Display".to_string(),
            x: 0,
            y: 0,
            width: 3024,
            height: 1964,
            scale_factor: 2.0,
            primary: true,
            is_virtual: Some(false),
            preset: None,
        };
        let snug_tablet = DisplayInfo {
            id: "cg-41".to_string(),
            name: "Snug Tablet".to_string(),
            x: 1512,
            y: 0,
            width: 2360,
            height: 1640,
            scale_factor: 2.0,
            primary: false,
            is_virtual: Some(true),
            preset: Some(VirtualDisplayPreset::Tablet),
        };
        let mixed = vec![snug_tablet.clone(), physical_primary.clone()];

        // 2. Desktop (!wants_virtual_display) picks physical display even when Snug is listed first.
        let desktop_init = select_initial_display_id(&InitialDisplaySelectInput {
            is_control: true,
            is_locked: false,
            defer_virtual_on_lock: false,
            wants_virtual_display: false,
            transferred_vd_id: None,
            displays: &mixed,
            vp_phys: (2560, 1440, 2.0),
        });
        assert_eq!(desktop_init, "cg-1");

        // 3. Mobile / explicit virtual display (wants_virtual_display == true) picks Snug display.
        let mobile_init = select_initial_display_id(&InitialDisplaySelectInput {
            is_control: true,
            is_locked: false,
            defer_virtual_on_lock: false,
            wants_virtual_display: true,
            transferred_vd_id: None,
            displays: &mixed,
            vp_phys: (2360, 1640, 2.0),
        });
        assert_eq!(mobile_init, "cg-41");

        // 4. Clamshell/headless host with zero physical displays falls back gracefully to virtual display.
        let virtual_only = vec![snug_tablet.clone()];
        let headless_init = select_initial_display_id(&InitialDisplaySelectInput {
            is_control: true,
            is_locked: false,
            defer_virtual_on_lock: false,
            wants_virtual_display: false,
            transferred_vd_id: None,
            displays: &virtual_only,
            vp_phys: (2560, 1440, 2.0),
        });
        assert_eq!(headless_init, "cg-41");

        // 5. Reconcile & poll must never auto-switch to Snug when wants_virtual_display == false.
        let vp = ClientViewport {
            width: 1440,
            height: 900,
            scale_factor: 2.0,
        };
        assert_eq!(
            resolve_snug_reconcile_target(&SnugReconcileContext {
                displays: &mixed,
                current_active: "cg-1",
                can_control: true,
                user_selected: false,
                wants_virtual_display: false,
                snug_switched: false,
                allow_initial_attach: true,
                viewport: Some(&vp),
                defer_unsettled_snug: false,
            }),
            None
        );
        let poll_desktop = resolve_poll_display_reconcile(&PollDisplayReconcileInput {
            displays: &mixed,
            current_active: "cg-1",
            can_control: true,
            user_selected: false,
            wants_virtual_display: false,
            snug_switched: false,
            locked_now: false,
            defer_virtual_on_lock: false,
            privacy_curtain_active: false,
            snug_now: true,
            session_virtual_display_id: None,
            session_elapsed: Duration::from_secs(1),
            unlocked_attach_until: None,
            now: Instant::now(),
            fake_capture: true,
            viewport: Some(&vp),
        });
        assert_eq!(poll_desktop.next_active, "cg-1");
        assert!(!poll_desktop.auto_switched_to_snug);

        // If the active display vanishes on a physical-preferring session, prefer remaining physical display.
        let poll_vanished = resolve_poll_display_reconcile(&PollDisplayReconcileInput {
            displays: &mixed,
            current_active: "cg-gone",
            can_control: true,
            user_selected: false,
            wants_virtual_display: false,
            snug_switched: false,
            locked_now: false,
            defer_virtual_on_lock: false,
            privacy_curtain_active: false,
            snug_now: true,
            session_virtual_display_id: None,
            session_elapsed: Duration::from_secs(1),
            unlocked_attach_until: None,
            now: Instant::now(),
            fake_capture: true,
            viewport: Some(&vp),
        });
        assert_eq!(poll_vanished.next_active, "cg-1");
    }

    #[test]
    fn snug_reconcile_defers_incompatible_phone_display_while_tablet_screen_is_configured() {
        use crate::snug_bridge::SnugFormFactor;

        let physical = DisplayInfo {
            id: "cg-3".to_string(),
            name: "Main Monitor".to_string(),
            x: 0,
            y: 0,
            width: 3840,
            height: 2160,
            scale_factor: 2.0,
            primary: true,
            is_virtual: Some(false),
            preset: None,
        };
        let snug_phone = DisplayInfo {
            id: "cg-216".to_string(),
            name: "Snug Phone".to_string(),
            x: -660,
            y: 0,
            width: 1320,
            height: 2322,
            scale_factor: 2.0,
            primary: false,
            is_virtual: Some(true),
            preset: Some(VirtualDisplayPreset::Phone),
        };
        let snug_tablet = DisplayInfo {
            id: "cg-217".to_string(),
            name: "Snug Tablet".to_string(),
            x: 1920,
            y: 0,
            width: 2420,
            height: 1668,
            scale_factor: 2.0,
            primary: false,
            is_virtual: Some(true),
            preset: Some(VirtualDisplayPreset::Tablet),
        };
        let configured_both = vec![
            SnugConfiguredScreen {
                name: "Snug Phone".to_string(),
                form_factor: SnugFormFactor::Phone,
                orientation_landscape: Some(false),
                base_width: Some(660.0),
            },
            SnugConfiguredScreen {
                name: "Snug Tablet".to_string(),
                form_factor: SnugFormFactor::TabletOrDesktop,
                orientation_landscape: Some(true),
                base_width: Some(1210.0),
            },
        ];
        let ipad_vp = ClientViewport {
            width: 1210,
            height: 834,
            scale_factor: 2.0,
        };

        // Cold-start race: Snug spawns portrait Phone first (~0.8s before Tablet).
        // During settle window, iPad must NOT prematurely attach to portrait Phone.
        let phone_only = vec![physical.clone(), snug_phone.clone()];
        assert_eq!(
            resolve_snug_reconcile_target_with_config(
                &SnugReconcileContext {
                    displays: &phone_only,
                    current_active: "cg-3",
                    can_control: true,
                    user_selected: false,
                    wants_virtual_display: true,
                    snug_switched: false,
                    allow_initial_attach: true,
                    viewport: Some(&ipad_vp),
                    defer_unsettled_snug: true,
                },
                &configured_both,
            ),
            None
        );

        // Once Snug Tablet appears, iPad attaches immediately to the tablet display.
        let both_present = vec![physical.clone(), snug_phone.clone(), snug_tablet];
        assert_eq!(
            resolve_snug_reconcile_target_with_config(
                &SnugReconcileContext {
                    displays: &both_present,
                    current_active: "cg-3",
                    can_control: true,
                    user_selected: false,
                    wants_virtual_display: true,
                    snug_switched: false,
                    allow_initial_attach: true,
                    viewport: Some(&ipad_vp),
                    defer_unsettled_snug: true,
                },
                &configured_both,
            ),
            Some("cg-217".to_string())
        );

        // After the settle window expires (defer_unsettled_snug == false), falls back to available Snug screen.
        assert_eq!(
            resolve_snug_reconcile_target_with_config(
                &SnugReconcileContext {
                    displays: &phone_only,
                    current_active: "cg-3",
                    can_control: true,
                    user_selected: false,
                    wants_virtual_display: true,
                    snug_switched: false,
                    allow_initial_attach: true,
                    viewport: Some(&ipad_vp),
                    defer_unsettled_snug: false,
                },
                &configured_both,
            ),
            Some("cg-216".to_string())
        );

        // If config only enables Phone (no Tablet configured), do not stall needlessly.
        let configured_phone_only = vec![configured_both[0].clone()];
        assert_eq!(
            resolve_snug_reconcile_target_with_config(
                &SnugReconcileContext {
                    displays: &phone_only,
                    current_active: "cg-3",
                    can_control: true,
                    user_selected: false,
                    wants_virtual_display: true,
                    snug_switched: false,
                    allow_initial_attach: true,
                    viewport: Some(&ipad_vp),
                    defer_unsettled_snug: true,
                },
                &configured_phone_only,
            ),
            Some("cg-216".to_string())
        );
    }

    #[test]
    fn tiled_fallback_bounds_fps_and_strips_for_mobile_and_high_res_clients() {
        // High-res tablet (2420x1668 = 4.04 MP) requesting 120 FPS in tiled fallback -> capped at 30 FPS & 4 strips
        let tablet_pixels = 2420u64 * 1668u64;
        assert_eq!(effective_tiled_fps_cap(Platform::Ios, tablet_pixels, 120), 30);
        assert_eq!(effective_tiled_fps_cap(Platform::Ios, tablet_pixels, 24), 24);
        assert_eq!(effective_tiled_max_strips(Platform::Ios, tablet_pixels), Some(4));

        // Smaller mobile display (< 2 MP) -> capped at 45 FPS & 4 strips
        let phone_pixels = 1280u64 * 720u64;
        assert_eq!(effective_tiled_fps_cap(Platform::Android, phone_pixels, 120), 45);
        assert_eq!(effective_tiled_max_strips(Platform::Android, phone_pixels), Some(4));

        // High-res desktop (4K) -> capped at 60 FPS & 8 strips
        let uhd_pixels = 3840u64 * 2160u64;
        assert_eq!(effective_tiled_fps_cap(Platform::Macos, uhd_pixels, 120), 60);
        assert_eq!(effective_tiled_max_strips(Platform::Macos, uhd_pixels), Some(8));

        // Standard 1080p desktop -> uncapped
        let fhd_pixels = 1920u64 * 1080u64;
        assert_eq!(effective_tiled_fps_cap(Platform::Windows, fhd_pixels, 120), 120);
        assert_eq!(effective_tiled_max_strips(Platform::Windows, fhd_pixels), None);
    }

    #[test]
    fn format_virtual_display_error_notice_only_claims_not_installed_for_driver_not_installed() {
        let (lvl_missing, code_missing, text_missing) = format_virtual_display_error_notice(
            &VirtualDisplayError::DriverNotInstalled,
            false,
            true,
            false,
        );
        assert_eq!(lvl_missing, NoticeLevel::Warn);
        assert_eq!(code_missing, "virtual_display_unavailable");
        assert!(text_missing.contains("尚未安装虚拟屏驱动"));

        let (lvl_locked, code_locked, text_locked) = format_virtual_display_error_notice(
            &VirtualDisplayError::ScreenLocked,
            false,
            true,
            false,
        );
        assert_eq!(lvl_locked, NoticeLevel::Info);
        assert_eq!(code_locked, "virtual_display_deferred_locked");
        assert_eq!(text_locked, "请先解锁电脑，解锁后将自动切换至虚拟屏");
        assert!(!text_locked.contains("未安装"));

        for err in [
            VirtualDisplayError::DriverHandleStale {
                win32_error: Some(5),
            },
            VirtualDisplayError::ActivationTimeout {
                driver: VirtualDisplayDriver::Vdd,
            },
            VirtualDisplayError::ActivationTimeout {
                driver: VirtualDisplayDriver::MttVdd,
            },
            VirtualDisplayError::PipePermissionOrBusy {
                win32_error: Some(231),
            },
            VirtualDisplayError::MaxDisplaysReached,
            VirtualDisplayError::ResizeFailed {
                win32_error: Some(87),
            },
            VirtualDisplayError::BackendUnavailable {
                detail: "test".to_string(),
            },
        ] {
            let (_lvl, code, text) = format_virtual_display_error_notice(&err, false, true, false);
            assert_ne!(
                code, "virtual_display_unavailable",
                "non-missing error {err:?} must not map to virtual_display_unavailable"
            );
            assert!(
                !text.contains("尚未安装"),
                "non-missing error {err:?} must not claim driver is not installed: {text}"
            );
        }
    }

    #[tokio::test]
    async fn locked_virtual_display_ensure_defers_without_slot_leak_and_auto_creates_on_unlock() {
        let cfg = HostServerConfig {
            bind_addr: "127.0.0.1:0".parse().unwrap(),
            identity: IdentityKeypair::generate(),
            device_name: "win-lock-defer-test".to_string(),
            allow_incoming: true,
            lan_discovery: false,
            accept_password: true,
            accept_approve: false,
            default_permissions: Permissions::default(),
            quality: QualitySettings::default(),
            share_audio: false,
            clipboard_sync: false,
            temp_password_policy: TempPasswordPolicy::Never,
            auto_accept: false,
            fake_vdd: true,
            fake_windows: true,
            fake_capture: true,
            fake_input_log: None,
            download_dir: std::env::temp_dir(),
            sandbox_files: true,
            snug_state_path: None,
            fake_snug_companion: false,
            privacy_curtain: false,
            privacy_curtain_policy: None,
            resume_window: Duration::from_secs(60),
            drop_auto_lock_grace: Duration::from_secs(0),
            auto_lock_on_disconnect: AutoLockPolicy::Never,
            allow_remote_unlock: true,
            relay_url: None,
            relay_token: None,
            diag_log_path: None,
        };
        let state = start_host_server(cfg).expect("start host server");
        state
            .defer_windows_vd_on_lock_override
            .store(true, Ordering::Release);
        state.screen_lock.set_simulated_locked(true);
        let initial_displays = state.refresh_displays_blocking();
        let video_state = Arc::new(SessionVideoState {
            session_id: "sess-win-lock-vd".to_string(),
            peer_ip: "127.0.0.1".to_string(),
            client_platform: Platform::Ios,
            session_mode: SessionMode::Control,
            permissions: Permissions::default(),
            active_display_id: RwLock::new("synthetic-0".to_string()),
            active_is_virtual: AtomicBool::new(false),
            last_announced_displays: Mutex::new(initial_displays),
            user_selected_display: AtomicBool::new(false),
            wants_virtual_display: AtomicBool::new(false),
            snug_switched: AtomicBool::new(false),
            last_snug_companion: AtomicBool::new(false),
            session_started_at: Instant::now(),
            controller_viewport: Mutex::new(Some(ClientViewport {
                width: 393,
                height: 852,
                scale_factor: 3.0,
            })),
            user_overrode_quality: AtomicBool::new(false),
            can_control: true,
            can_terminal: true,
            quality: RwLock::new(state.config.read().unwrap().quality.clone()),
            tiled_codec: AtomicBool::new(false),
            h264_codec: AtomicBool::new(false),
            max_inflight: AtomicU32::new(MAX_INFLIGHT_VIDEO_FRAMES as u32),
            lossless_settle: AtomicBool::new(false),
            cursor_shape_enabled: AtomicBool::new(false),
            text_focus_enabled: AtomicBool::new(false),
            text_focus_gen: AtomicU64::new(0),
            text_focus_pointer: Mutex::new(TextFocusPointerState::default()),
            user_wants_audio: AtomicBool::new(false),
            audio_enabled: AtomicBool::new(false),
            sent_frame_seq: AtomicU32::new(0),
            acked_frame_seq: AtomicU32::new(0),
            inflight_motion: AtomicU32::new(0),
            last_frame_pixels: AtomicU64::new(0),
            output_scale_permille: AtomicU16::new(1000),
            force_refresh: AtomicBool::new(false),
            display_reconcile_epoch: AtomicU64::new(0),
            display_commit_lock: Arc::new(Mutex::new(())),
            screen_locked: AtomicBool::new(true),
            last_capture_err_ms: AtomicU64::new(0),
            last_input_wake_ms: AtomicU64::new(0),
            capture_shot_inflight: Arc::new(AtomicUsize::new(0)),
            wake_notify: Notify::new(),
            auth_dialog_wake: Notify::new(),
            abr: Mutex::new(AbrController::new()),
        });
        let (ctrl_tx, mut ctrl_rx) = mpsc::unbounded_channel();
        let (display_tx, mut display_rx) = mpsc::unbounded_channel();
        let (_stop_tx, stop_rx) = watch::channel(false);

        let drain_msgs =
            |rx: &mut mpsc::UnboundedReceiver<CtrlOutboundItem>| -> Vec<DirectControlMsg> {
                let mut out = Vec::new();
                while let Ok(item) = rx.try_recv() {
                    if let CtrlOutboundItem::Frame {
                        channel: CHAN_CONTROL,
                        payload,
                    } = item
                    {
                        out.push(decode_json_slice(&payload).expect("decode DirectControlMsg"));
                    }
                }
                out
            };

        // 1. Request virtual display while host is locked -> defers cleanly, zero slot leaks, gentle Notice.
        execute_display_task(
            "sess-win-lock-vd",
            DisplayTask::VirtualDisplay {
                action: VirtualDisplayAction::Ensure,
                width: Some(1080),
                height: Some(1900),
                scale_factor: Some(2.0),
                preset: Some(VirtualDisplayPreset::Phone),
                clarity: None,
            },
            &video_state,
            &ctrl_tx,
            &state,
            &stop_rx,
        )
        .await;

        assert!(video_state.wants_virtual_display.load(Ordering::Acquire));
        assert!(
            state.virtual_display.list_virtual_displays().is_empty(),
            "locked Ensure must not allocate/leak any virtual display slot"
        );
        assert_eq!(*video_state.active_display_id.read().unwrap(), "synthetic-0");
        let msgs_locked = drain_msgs(&mut ctrl_rx);
        assert!(
            msgs_locked.iter().any(|m| matches!(
                m,
                DirectControlMsg::Notice {
                    level: NoticeLevel::Info,
                    code,
                    text,
                } if code == "virtual_display_deferred_locked"
                    && text == "请先解锁电脑，解锁后将自动切换至虚拟屏"
            )),
            "expected gentle deferred-locked Notice, got {msgs_locked:?}"
        );

        // 2. Host unlocks locally -> display poll tick triggers ReconcileViewport, which auto-creates & switches!
        let file_state = Arc::new(Mutex::new(SessionFileState::new()));
        let (term_tx, _term_rx) = mpsc::channel(8);
        let term_state = SessionTerminalState::new(term_tx, SessionMode::Control);
        let active_downloads = Arc::new(Mutex::new(HashMap::new()));
        let mut tracker = DisplayPollLoopTracker {
            prev_poll_locked: true,
            unlocked_attach_until: None,
            last_can_unlock: true,
            last_requires_service: None,
            last_virtual_ids: Vec::new(),
            auth_dialog_tracker: Arc::new(Mutex::new(SessionAuthDialogTracker::default())),
        };
        let poll_ctx = DisplayPollSessionCtx {
            state: &state,
            video_state: &video_state,
            ctrl_tx: &ctrl_tx,
            display_tx: Some(&display_tx),
            term_state: &term_state,
            file_state: &file_state,
            active_downloads: &active_downloads,
            can_poll_auth_dialog: false,
            defer_virtual_on_lock: true,
        };
        state.screen_lock.set_simulated_locked(false);
        run_display_poll_tick(&poll_ctx, &mut tracker).await;

        let queued_task = display_rx
            .try_recv()
            .expect("unlock poll tick should enqueue ReconcileViewport");
        assert!(matches!(queued_task, DisplayTask::ReconcileViewport));

        execute_display_task(
            "sess-win-lock-vd",
            queued_task,
            &video_state,
            &ctrl_tx,
            &state,
            &stop_rx,
        )
        .await;

        assert_eq!(state.virtual_display.list_virtual_displays().len(), 1);
        assert!(video_state.active_is_virtual.load(Ordering::Acquire));
        let active_after = video_state.active_display_id.read().unwrap().clone();
        assert_ne!(active_after, "synthetic-0");
        let msgs_after = drain_msgs(&mut ctrl_rx);
        assert!(
            msgs_after.iter().any(|m| matches!(
                m,
                DirectControlMsg::DisplayChanged { active_display_id, .. } if active_display_id == &active_after
            )),
            "expected DisplayChanged to virtual display after unlock, got {msgs_after:?}"
        );

        state.shutdown();
    }

    #[tokio::test]
    async fn visual_session_healer_guard_tracks_authenticated_control_and_view_only() {
        let cfg = HostServerConfig {
            bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
            fake_capture: true,
            ..Default::default()
        };
        let state = start_host_server(cfg).expect("start host server");

        let make_summary = |sid: &str, mode: SessionMode, host_fp: Option<String>| ActiveHostSession {
            session_id: sid.to_string(),
            controller: HelloClientInfo {
                id: format!("ctl-{sid}"),
                name: "Controller".to_string(),
                platform: Platform::Macos,
                host_fingerprint: host_fp,
            },
            remote_addr: "127.0.0.1:50001".to_string(),
            mode,
            started_at: 1,
            state: "connected".to_string(),
        };

        // 1. Unauthenticated awaiting-approval Control session does NOT hold a healer guard.
        let (c0, _r0) = mpsc::unbounded_channel();
        let (k0, _kr0) = watch::channel(false);
        state.upsert_session_record(
            make_summary("sess-pending", SessionMode::Control, None),
            c0,
            k0,
            false,
            Permissions::default(),
            String::new(),
            false,
            None,
            None,
            SessionAuthKind::InteractiveApproval,
            false,
            false,
        );
        assert!(state
            .sessions
            .lock()
            .unwrap()
            .get("sess-pending")
            .unwrap()
            ._healer_guard
            .is_none());

        // 2. Authenticated File and Terminal sessions do NOT hold a healer guard.
        for (sid, mode) in [
            ("sess-file", SessionMode::File),
            ("sess-term", SessionMode::Terminal),
        ] {
            let (c, _r) = mpsc::unbounded_channel();
            let (k, _kr) = watch::channel(false);
            state
                .try_upsert_authenticated_session_record(
                    make_summary(sid, mode, None),
                    c,
                    k,
                    Permissions::default(),
                    String::new(),
                    false,
                    None,
                    None,
                    SessionAuthKind::UnattendedCredential,
                    false,
                    false,
                )
                .expect("non-visual session should insert");
            assert!(state
                .sessions
                .lock()
                .unwrap()
                .get(sid)
                .unwrap()
                ._healer_guard
                .is_none());
        }

        // 3. Self-connection rejected Control session is never inserted.
        let (c_self, _r_self) = mpsc::unbounded_channel();
        let (k_self, _kr_self) = watch::channel(false);
        let rejected = state.try_upsert_authenticated_session_record(
            make_summary(
                "sess-self",
                SessionMode::Control,
                Some(state.fingerprint.clone()),
            ),
            c_self,
            k_self,
            Permissions::default(),
            "synthetic-0".to_string(),
            false,
            None,
            None,
            SessionAuthKind::UnattendedCredential,
            false,
            false,
        );
        assert!(rejected.is_err());
        assert!(!state.sessions.lock().unwrap().contains_key("sess-self"));

        // 4. Authenticated Control & View sessions hold healer guards until removed.
        for (sid, mode) in [
            ("sess-ctl", SessionMode::Control),
            ("sess-view", SessionMode::View),
        ] {
            let (c, _r) = mpsc::unbounded_channel();
            let (k, _kr) = watch::channel(false);
            state
                .try_upsert_authenticated_session_record(
                    make_summary(sid, mode, None),
                    c,
                    k,
                    Permissions::default(),
                    "synthetic-0".to_string(),
                    false,
                    None,
                    None,
                    SessionAuthKind::UnattendedCredential,
                    false,
                    false,
                )
                .expect("visual session should insert");
            assert!(state
                .sessions
                .lock()
                .unwrap()
                .get(sid)
                .unwrap()
                ._healer_guard
                .is_some());
        }

        let removed_ctl = state.remove_session_record("sess-ctl");
        assert!(removed_ctl.was_authenticated_desktop);
        assert!(state.has_active_desktop_sessions());
        let removed_view = state.remove_session_record("sess-view");
        assert!(removed_view.was_authenticated_desktop);
        assert!(!state.has_active_desktop_sessions());

        state.shutdown();
    }
}
