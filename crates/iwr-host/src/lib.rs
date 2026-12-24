pub mod abr;
pub mod audio_hub;
pub mod auth;
pub mod auth_dialog;
pub mod clipboard;
pub mod clipboard_wire;
pub mod diag_log;
pub mod files;
pub mod files_zip;
pub(crate) mod files_zip_format;
pub mod h264_session;
pub mod macos_dock_guard;
pub mod outbound;
pub mod privacy_curtain;
pub mod relay;
mod relay_bridge;
mod relay_connector;
mod relay_handlers;
mod relay_http;
mod relay_pair;
pub mod resume;
pub mod screen_lock;
pub mod server;
pub mod snug_bridge;
pub mod terminal;
pub mod text_focus;
pub mod virtual_display;
pub mod window_restore;
pub mod workbench;
pub(crate) mod ws_close;

use std::io;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use iwr_capture::CaptureBackend;
use iwr_protocol::{
    DisplayInfo, HelloClientInfo, IdentityKeypair, Permissions, Platform, QualitySettings,
    SessionMode, TempPasswordPolicy, VirtualDisplayDriver, VirtualDisplayPreset,
    DEFAULT_DIRECT_PORT,
};
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;

pub use iwr_protocol::{AutoLockPolicy, PrivacyCurtainPolicy};

#[cfg(windows)]
pub use iwr_capture::win32::Win32CaptureBackend;
pub use iwr_capture::{
    decode_worker_capture_header, encode_worker_capture_header, macos_request_screen_capture,
    macos_screen_capture_permitted, CaptureBackend as HostCaptureBackend, RawRgbaFrame,
};
#[cfg(windows)]
pub use iwr_input::win32::{
    sync_thread_input_desktop as win32_sync_thread_input_desktop, Win32InputBackend,
};
pub use iwr_input::{
    macos_accessibility_permitted, macos_request_accessibility, DisplayBounds, InputBackend,
    RecordedInputOp,
};
pub use auth_dialog::DetectedAuthDialog;
pub use relay::{
    build_relay_bind_transcript, build_relay_connect_endpoint, normalize_relay_base_url,
    start_blind_relay_server, BlindRelayServer, RelayConfig, DEFAULT_RELAY_PORT,
};
pub use resume::DEFAULT_DROP_AUTO_LOCK_GRACE;
pub use text_focus::TextFocusProbeResult;
pub use virtual_display::{
    build_parsec_vdd_ioctl_buffers, VdHostDiagnostics, VirtualDisplayError, VDD_IOCTL_ADD,
    VDD_IOCTL_REMOVE, VDD_IOCTL_UPDATE, VDD_IOCTL_VERSION,
};

use crate::server::{refresh_temp_and_emit, set_perm_and_emit, start_host_server, SharedHostState};

#[derive(Clone)]
pub struct HostServerConfig {
    pub bind_addr: SocketAddr,
    pub identity: IdentityKeypair,
    pub device_name: String,
    pub allow_incoming: bool,
    pub lan_discovery: bool,
    pub accept_password: bool,
    pub accept_approve: bool,
    pub default_permissions: Permissions,
    pub quality: QualitySettings,
    pub share_audio: bool,
    pub clipboard_sync: bool,
    pub temp_password_policy: TempPasswordPolicy,
    pub auto_accept: bool,
    pub fake_vdd: bool,
    pub fake_windows: bool,
    pub fake_capture: bool,
    pub fake_input_log: Option<PathBuf>,
    pub download_dir: PathBuf,
    pub sandbox_files: bool,
    pub snug_state_path: Option<PathBuf>,
    pub fake_snug_companion: bool,
    pub privacy_curtain: bool,
    pub privacy_curtain_policy: Option<PrivacyCurtainPolicy>,
    pub resume_window: Duration,
    pub drop_auto_lock_grace: Duration,
    pub auto_lock_on_disconnect: AutoLockPolicy,
    pub allow_remote_unlock: bool,
    pub relay_url: Option<String>,
    pub relay_token: Option<String>,
    pub diag_log_path: Option<PathBuf>,
}

impl std::fmt::Debug for HostServerConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostServerConfig")
            .field("bind_addr", &self.bind_addr)
            .field("identity", &self.identity)
            .field("device_name", &self.device_name)
            .field("allow_incoming", &self.allow_incoming)
            .field("lan_discovery", &self.lan_discovery)
            .field("relay_url", &self.relay_url)
            .field(
                "has_relay_token",
                &self.relay_token.as_deref().is_some_and(|t| !t.is_empty()),
            )
            .finish_non_exhaustive()
    }
}

impl Default for HostServerConfig {
    fn default() -> Self {
        Self {
            bind_addr: SocketAddr::from(([0, 0, 0, 0], DEFAULT_DIRECT_PORT)),
            identity: IdentityKeypair::generate(),
            device_name: "iwRemote-Host".to_string(),
            allow_incoming: true,
            lan_discovery: true,
            accept_password: true,
            accept_approve: true,
            default_permissions: Permissions::default(),
            quality: QualitySettings::default(),
            share_audio: true,
            clipboard_sync: true,
            temp_password_policy: TempPasswordPolicy::AfterSession,
            auto_accept: false,
            fake_vdd: false,
            fake_windows: false,
            fake_capture: false,
            fake_input_log: None,
            download_dir: std::env::temp_dir().join("iwRemote-downloads"),
            sandbox_files: false,
            snug_state_path: None,
            fake_snug_companion: false,
            privacy_curtain: false,
            privacy_curtain_policy: None,
            resume_window: resume::DEFAULT_RESUME_WINDOW,
            drop_auto_lock_grace: resume::DEFAULT_DROP_AUTO_LOCK_GRACE,
            auto_lock_on_disconnect: AutoLockPolicy::Always,
            allow_remote_unlock: true,
            relay_url: None,
            relay_token: None,
            diag_log_path: None,
        }
    }
}

impl HostServerConfig {
    pub fn effective_privacy_curtain_policy(&self) -> PrivacyCurtainPolicy {
        self.privacy_curtain_policy.unwrap_or(if self.privacy_curtain {
            PrivacyCurtainPolicy::Always
        } else {
            PrivacyCurtainPolicy::Off
        })
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostConfigPatch {
    pub device_name: Option<String>,
    pub allow_incoming: Option<bool>,
    pub lan_discovery: Option<bool>,
    pub accept_password: Option<bool>,
    pub accept_approve: Option<bool>,
    pub default_permissions: Option<Permissions>,
    pub quality: Option<QualitySettings>,
    pub share_audio: Option<bool>,
    pub clipboard_sync: Option<bool>,
    pub temp_password_policy: Option<TempPasswordPolicy>,
    pub auto_accept: Option<bool>,
    pub privacy_curtain_policy: Option<PrivacyCurtainPolicy>,
    pub auto_lock_on_disconnect: Option<AutoLockPolicy>,
    pub allow_remote_unlock: Option<bool>,
    pub relay_url: Option<String>,
    pub relay_token: Option<String>,
}

impl std::fmt::Debug for HostConfigPatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostConfigPatch")
            .field("device_name", &self.device_name)
            .field("allow_incoming", &self.allow_incoming)
            .field("relay_url", &self.relay_url)
            .field(
                "has_relay_token",
                &self.relay_token.as_deref().is_some_and(|t| !t.is_empty()),
            )
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PasswordSnapshot {
    pub temp: String,
    pub has_permanent: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActiveHostSession {
    pub session_id: String,
    pub controller: HelloClientInfo,
    pub remote_addr: String,
    pub mode: SessionMode,
    pub started_at: u64,
    pub state: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VirtualDisplayStatus {
    pub supported: bool,
    pub driver: VirtualDisplayDriver,
    pub max_displays: usize,
    pub displays: Vec<DisplayInfo>,
    pub privacy_curtain: bool,
    #[serde(default)]
    pub privacy_curtain_enabled: bool,
    #[serde(default)]
    pub privacy_curtain_supported: bool,
    #[serde(default)]
    pub privacy_curtain_policy: PrivacyCurtainPolicy,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "camelCase")]
pub enum HostRuntimeEvent {
    #[serde(rename_all = "camelCase")]
    SessionsChanged { sessions: Vec<ActiveHostSession> },
    #[serde(rename_all = "camelCase")]
    PasswordsChanged { passwords: PasswordSnapshot },
    #[serde(rename_all = "camelCase")]
    IncomingApproval {
        session_id: String,
        client_id: String,
        client_name: String,
        client_platform: Platform,
        mode: SessionMode,
        remote_addr: String,
        expires_at: u64,
    },
    #[serde(rename_all = "camelCase")]
    VirtualDisplayChanged { status: VirtualDisplayStatus },
    #[serde(rename_all = "camelCase")]
    PrivacyCurtainChanged { enabled: bool },
    #[serde(rename_all = "camelCase")]
    MacosPermissionNeeded {
        screen_missing: bool,
        accessibility_missing: bool,
    },
}

pub struct HostRuntime {
    inner: Arc<SharedHostState>,
}

impl HostRuntime {
    pub fn start(config: HostServerConfig) -> Result<Arc<Self>, io::Error> {
        let inner = start_host_server(config)?;
        Ok(Arc::new(Self { inner }))
    }

    pub fn bound_port(&self) -> u16 {
        self.inner.bound_port
    }

    pub fn fingerprint(&self) -> String {
        self.inner.fingerprint.clone()
    }

    pub fn local_addrs(&self) -> Vec<String> {
        self.inner.local_addrs()
    }

    pub fn get_passwords(&self) -> PasswordSnapshot {
        self.inner.auth.snapshot()
    }

    pub fn refresh_temp_password(&self) -> String {
        refresh_temp_and_emit(&self.inner).temp
    }

    pub fn set_permanent_password(&self, pw: Option<&str>) -> Result<(), String> {
        set_perm_and_emit(&self.inner, pw).map(|_| ())
    }

    pub fn update_config(&self, patch: HostConfigPatch) {
        self.inner.update_config(patch);
    }

    pub fn list_sessions(&self) -> Vec<ActiveHostSession> {
        self.inner.list_sessions()
    }

    pub fn set_outbound_targets<I, S>(&self, targets: I)
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        self.inner.set_outbound_targets(targets);
    }

    pub fn outbound_targets(&self) -> Vec<String> {
        self.inner.outbound_targets()
    }

    pub fn disconnect_session(&self, session_id: &str) {
        self.inner.disconnect_session(session_id);
    }

    pub fn disconnect_all(&self) {
        self.inner.disconnect_all();
    }

    pub fn respond_approval(&self, session_id: &str, accept: bool) {
        let _ = self.inner.auth.respond_approval(session_id, accept);
    }

    pub fn virtual_display_status(&self) -> VirtualDisplayStatus {
        self.inner.virtual_display_status()
    }

    pub fn probe_virtual_display(&self) -> (VirtualDisplayStatus, VdHostDiagnostics) {
        self.inner.probe_virtual_display()
    }

    pub fn create_manual_virtual_display(
        &self,
        preset: VirtualDisplayPreset,
        width: Option<u32>,
        height: Option<u32>,
        scale: Option<f64>,
    ) -> Option<DisplayInfo> {
        self.inner
            .create_manual_virtual_display(preset, width, height, scale)
    }

    pub fn remove_manual_virtual_display(&self, id: &str) -> bool {
        self.inner.remove_manual_virtual_display(id)
    }

    pub fn set_privacy_curtain_policy(
        &self,
        policy: PrivacyCurtainPolicy,
    ) -> PrivacyCurtainPolicy {
        self.inner.set_privacy_curtain_policy(policy)
    }

    pub fn set_manual_privacy_curtain(&self, enabled: bool) -> bool {
        self.inner.set_manual_privacy_curtain(enabled)
    }

    pub fn trigger_local_privacy_exit(&self) {
        self.inner.trigger_local_privacy_exit();
    }

    pub fn set_simulated_screen_locked(&self, locked: bool) {
        self.inner.screen_lock.set_simulated_locked(locked);
    }

    pub fn set_simulated_unlock_password(&self, password: &str) {
        self.inner.screen_lock.set_simulated_password(password);
    }

    pub fn is_simulated_screen_locked(&self) -> bool {
        self.inner.screen_lock.is_simulated_locked()
    }

    pub fn set_simulated_text_focus(&self, focus: Option<TextFocusProbeResult>) {
        let mut guard = self
            .inner
            .simulated_text_focus
            .write()
            .unwrap_or_else(|e| e.into_inner());
        *guard = focus;
    }

    pub fn set_simulated_auth_dialog(&self, dialog: Option<DetectedAuthDialog>) {
        self.inner.auth_dialog.set_simulated_auth_dialog(dialog);
    }

    pub fn has_active_control_sessions(&self) -> bool {
        self.inner.has_active_control_sessions()
    }

    pub fn snug_power_assertion_wanted(&self) -> bool {
        self.inner.snug_writer.last_snug_assertion_wanted()
    }

    pub fn recorded_input_ops(&self) -> Vec<RecordedInputOp> {
        self.inner.recorded_input_ops()
    }

    pub fn capture_backend(&self) -> &Arc<dyn CaptureBackend> {
        &self.inner.capture
    }

    pub fn write_local_clipboard(&self, text: &str) -> bool {
        self.inner.clipboard.write_text(text)
    }

    pub fn write_local_clipboard_image(&self, png_bytes: &[u8]) -> bool {
        self.inner.clipboard.write_local_image(png_bytes)
    }

    pub fn last_clipboard_image_dims(&self) -> Option<(u32, u32, usize)> {
        self.inner.clipboard.last_written_image_dims()
    }

    pub fn read_clipboard_image_png(&self) -> Option<Vec<u8>> {
        self.inner.clipboard.read_image_png()
    }

    pub fn subscribe_events(&self) -> broadcast::Receiver<HostRuntimeEvent> {
        self.inner.events_tx.subscribe()
    }

    pub fn shutdown(&self) {
        self.inner.shutdown();
    }
}

impl Drop for HostRuntime {
    fn drop(&mut self) {
        self.inner.shutdown();
    }
}
