use serde::{Deserialize, Serialize};

use crate::crypto::ProtocolError;
use crate::{
    CLIPBOARD_IMAGE_MAX_CHUNKS, CLIPBOARD_IMAGE_SLICE_BYTES, H264_FLAG_KEYFRAME, VIDEO_CODEC_H264,
    VIDEO_CODEC_JPEG, VIDEO_CODEC_PNG, VIDEO_CODEC_TILED,
};

pub type WireError = ProtocolError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Platform {
    Windows,
    Macos,
    Linux,
    Ios,
    Android,
    Web,
}

impl Platform {
    pub fn current() -> Self {
        #[cfg(target_os = "windows")]
        {
            Self::Windows
        }
        #[cfg(target_os = "macos")]
        {
            Self::Macos
        }
        #[cfg(target_os = "linux")]
        {
            Self::Linux
        }
        #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
        {
            Self::Web
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum SessionMode {
    #[default]
    Control,
    View,
    File,
    Terminal,
}

impl SessionMode {
    /// Returns true for desktop-screen modes that stream video and can create
    /// reciprocal/self feedback loops (`Control` and `View`), false for `File`/`Terminal`.
    pub const fn is_desktop_screen(self) -> bool {
        matches!(self, Self::Control | Self::View)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AuthMethod {
    Password,
    Approve,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthFailReason {
    BadPassword,
    Locked,
    Rejected,
    Timeout,
    Disabled,
    Busy,
    ReciprocalControl,
    SelfConnection,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum KeyboardPopupMode {
    #[default]
    Auto,
    Pill,
    Manual,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NormalizedRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum QualityPreset {
    Smooth,
    #[default]
    Balanced,
    Hd,
    Custom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum CodecPreference {
    #[default]
    Auto,
    Jpeg,
    Png,
    H264,
    Vp9,
    Av1,
    Vp8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VirtualDisplayPreset {
    Auto,
    Phone,
    Tablet,
    Desktop,
    Custom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VirtualDisplayClarity {
    Readable,
    Sharpest,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum VirtualDisplayDriver {
    Vdd,
    #[serde(rename = "mtt-vdd")]
    MttVdd,
    Cgvirtual,
    Xrandr,
    Companion,
    Simulated,
    #[default]
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VirtualDisplayAction {
    Ensure,
    Resize,
    Remove,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WindowWorkbenchAction {
    Focus,
    Maximize,
    LeftHalf,
    RightHalf,
    Minimize,
    SnugFit,
    Restore,
    Close,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SpecialAction {
    CtrlAltDel,
    LockScreen,
    TaskManager,
    ShowDesktop,
    AltTab,
    Win,
    PrintScreen,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClipboardImageMime {
    #[serde(rename = "image/png")]
    Png,
    #[serde(rename = "image/jpeg")]
    Jpeg,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NoticeLevel {
    Info,
    Warn,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum RemoteCursorShape {
    #[default]
    Default,
    Pointer,
    Text,
    Crosshair,
    Move,
    EwResize,
    NsResize,
    NwseResize,
    NeswResize,
    Wait,
    Progress,
    NotAllowed,
    Grab,
    Grabbing,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum TempPasswordPolicy {
    #[default]
    AfterSession,
    Never,
    Manual,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PrivacyCurtainPolicy {
    Off,
    #[default]
    Auto,
    Always,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HostAuthDialogKey {
    Enter,
    Escape,
    Tab,
    Backspace,
    Space,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum HostAuthDialogOp {
    Click {
        nx: f64,
        ny: f64,
    },
    #[serde(rename_all = "camelCase")]
    SubmitText {
        text: String,
        #[serde(default)]
        press_enter: bool,
    },
    Key {
        key: HostAuthDialogKey,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum CtlHelloTag {
    #[default]
    #[serde(rename = "ctl-hello")]
    CtlHello,
}

/// Normalizes and validates a 16-hex Ed25519 host fingerprint to lowercase.
pub fn normalize_fingerprint(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.len() == 16 && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some(trimmed.to_ascii_lowercase())
    } else {
        None
    }
}

fn deserialize_optional_fingerprint<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw: Option<String> = Option::deserialize(deserializer)?;
    match raw {
        None => Ok(None),
        Some(s) => normalize_fingerprint(&s)
            .map(Some)
            .ok_or_else(|| serde::de::Error::custom("invalid hostFingerprint: expected 16 hex characters")),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HelloClientInfo {
    pub id: String,
    pub name: String,
    pub platform: Platform,
    #[serde(
        default,
        rename = "hostFingerprint",
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_optional_fingerprint"
    )]
    pub host_fingerprint: Option<String>,
}

impl HelloClientInfo {
    pub fn normalized_host_fingerprint(&self) -> Option<String> {
        self.host_fingerprint
            .as_deref()
            .and_then(normalize_fingerprint)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientViewportInfo {
    pub width: u32,
    pub height: u32,
    pub scale_factor: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CtlHello {
    pub t: CtlHelloTag,
    pub proto: u32,
    pub ephemeral_pk: String,
    pub nonce: String,
    pub client: HelloClientInfo,
    pub mode: SessionMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub viewport: Option<ClientViewportInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefer_virtual_display: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum HostHelloTag {
    #[default]
    #[serde(rename = "host-hello")]
    HostHello,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HelloHostInfo {
    pub fingerprint: String,
    pub name: String,
    pub platform: Platform,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HelloAuthParams {
    pub methods: Vec<AuthMethod>,
    pub salt: String,
    pub iterations: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostHello {
    pub t: HostHelloTag,
    pub proto: u32,
    pub ephemeral_pk: String,
    pub nonce: String,
    pub identity_pk: String,
    pub signature: String,
    pub host: HelloHostInfo,
    pub auth: HelloAuthParams,
}

const fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Permissions {
    pub control: bool,
    pub clipboard: bool,
    pub files: bool,
    #[serde(default)]
    pub audio: bool,
    #[serde(default = "default_true")]
    pub terminal: bool,
}

impl Default for Permissions {
    fn default() -> Self {
        Self {
            control: true,
            clipboard: true,
            files: true,
            audio: true,
            terminal: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct QualitySettings {
    pub preset: QualityPreset,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bitrate_kbps: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fps: Option<u32>,
    #[serde(default)]
    pub codec: CodecPreference,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DisplayInfo {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub x: i32,
    #[serde(default)]
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub scale_factor: f64,
    pub primary: bool,
    #[serde(rename = "virtual", default, skip_serializing_if = "Option::is_none")]
    pub is_virtual: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none", alias = "snugPreset")]
    pub preset: Option<VirtualDisplayPreset>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct HostCapabilities {
    pub virtual_display: bool,
    pub virtual_display_driver: VirtualDisplayDriver,
    pub privacy_curtain: bool,
    pub window_workbench: bool,
    #[serde(default)]
    pub snug_companion: bool,
    #[serde(default)]
    pub terminal: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_unlock: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub winlogon_service: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_launcher: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostInfoPayload {
    pub fingerprint: String,
    pub name: String,
    pub platform: Platform,
    pub displays: Vec<DisplayInfo>,
    pub active_display_id: String,
    pub permissions: Permissions,
    pub quality: QualitySettings,
    #[serde(default)]
    pub audio: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<HostCapabilities>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub privacy_curtain: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteWindowInfo {
    pub id: String,
    pub title: String,
    pub app_name: String,
    pub minimized: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_active_display: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_data_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub can_restore: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub executable: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RemoteAppSource {
    System,
    StartMenu,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteAppInfo {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_data_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<RemoteAppSource>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FsEntry {
    pub name: String,
    pub dir: bool,
    pub size: u64,
    pub mtime: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FsListResult {
    pub path: String,
    pub parent: Option<String>,
    pub entries: Vec<FsEntry>,
    pub sep: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t")]
pub enum DirectControlMsg {
    #[serde(rename = "auth-password", rename_all = "camelCase")]
    AuthPassword { proof: String },
    #[serde(rename = "auth-approve", rename_all = "camelCase")]
    AuthApprove,
    #[serde(rename = "auth-resume", rename_all = "camelCase")]
    AuthResume { token: String },
    #[serde(rename = "auth-result", rename_all = "camelCase")]
    AuthResult {
        ok: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        permissions: Option<Permissions>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        host_info: Option<HostInfoPayload>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<AuthFailReason>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        retry: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        remaining: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resume_token: Option<String>,
    },
    #[serde(rename = "host-info", rename_all = "camelCase")]
    HostInfo(HostInfoPayload),
    #[serde(rename = "select-display", rename_all = "camelCase")]
    SelectDisplay { display_id: String },
    #[serde(rename = "display-changed", rename_all = "camelCase")]
    DisplayChanged {
        displays: Vec<DisplayInfo>,
        active_display_id: String,
    },
    #[serde(rename = "set-quality", rename_all = "camelCase")]
    SetQuality { quality: QualitySettings },
    #[serde(rename = "set-audio", rename_all = "camelCase")]
    SetAudio { enabled: bool },
    #[serde(rename = "stream-caps", rename_all = "camelCase")]
    StreamCaps {
        #[serde(default)]
        tiled_codec: bool,
        #[serde(default)]
        h264_codec: bool,
        #[serde(default)]
        max_inflight: u8,
        #[serde(default)]
        lossless_settle: bool,
        #[serde(default)]
        cursor_shape: bool,
        #[serde(default)]
        text_focus: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        output_scale_permille: Option<u16>,
    },
    #[serde(rename = "cursor-shape", rename_all = "camelCase")]
    CursorShape { shape: RemoteCursorShape },
    #[serde(rename = "text-input-focus", rename_all = "camelCase")]
    TextInputFocus {
        editable: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        element_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        caret_rect: Option<NormalizedRect>,
    },
    #[serde(rename = "video-ack", rename_all = "camelCase")]
    VideoAck { seq: u32 },
    #[serde(rename = "clipboard", rename_all = "camelCase")]
    Clipboard { text: String },
    #[serde(rename = "clipboard-pull", rename_all = "camelCase")]
    ClipboardPull { req_id: String },
    #[serde(rename = "clipboard-pull-result", rename_all = "camelCase")]
    ClipboardPullResult {
        req_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    #[serde(rename = "clipboard-image-pull", rename_all = "camelCase")]
    ClipboardImagePull { req_id: String },
    #[serde(rename = "clipboard-image-start", rename_all = "camelCase")]
    ClipboardImageStart {
        id: String,
        mime: ClipboardImageMime,
        total_bytes: u32,
        total_chunks: u16,
    },
    #[serde(rename = "clipboard-image-result", rename_all = "camelCase")]
    ClipboardImageResult {
        id: String,
        ok: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    #[serde(rename = "special", rename_all = "camelCase")]
    Special { action: SpecialAction },
    #[serde(rename = "client-viewport", rename_all = "camelCase")]
    ClientViewport {
        width: u32,
        height: u32,
        scale_factor: f64,
    },
    #[serde(rename = "virtual-display", rename_all = "camelCase")]
    VirtualDisplay {
        action: VirtualDisplayAction,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        width: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        height: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scale_factor: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        preset: Option<VirtualDisplayPreset>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        clarity: Option<VirtualDisplayClarity>,
    },
    #[serde(rename = "privacy-curtain", rename_all = "camelCase")]
    PrivacyCurtain { enabled: bool },
    #[serde(rename = "privacy-state", rename_all = "camelCase")]
    PrivacyState { enabled: bool },
    #[serde(rename = "window-list", rename_all = "camelCase")]
    WindowList { req_id: String },
    #[serde(rename = "window-list-result", rename_all = "camelCase")]
    WindowListResult {
        req_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        windows: Option<Vec<RemoteWindowInfo>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    #[serde(rename = "window-action", rename_all = "camelCase")]
    WindowAction {
        window_id: String,
        action: WindowWorkbenchAction,
    },
    #[serde(rename = "app-list", rename_all = "camelCase")]
    AppList { req_id: String },
    #[serde(rename = "app-list-result", rename_all = "camelCase")]
    AppListResult {
        req_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        apps: Option<Vec<RemoteAppInfo>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    #[serde(rename = "app-launch", rename_all = "camelCase")]
    AppLaunch { req_id: String, app_id: String },
    #[serde(rename = "app-launch-result", rename_all = "camelCase")]
    AppLaunchResult {
        req_id: String,
        app_id: String,
        ok: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        window_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    #[serde(rename = "capture-shot", rename_all = "camelCase")]
    CaptureShot { req_id: String },
    #[serde(rename = "capture-shot-result", rename_all = "camelCase")]
    CaptureShotResult {
        req_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        width: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        height: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        total_chunks: Option<u16>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    #[serde(rename = "fs-list", rename_all = "camelCase")]
    FsList {
        req_id: String,
        #[serde(default)]
        path: Option<String>,
    },
    #[serde(rename = "fs-list-result", rename_all = "camelCase")]
    FsListResult {
        req_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        result: Option<FsListResult>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    #[serde(rename = "fs-mkdir", rename_all = "camelCase")]
    FsMkdir {
        req_id: String,
        #[serde(default)]
        parent: Option<String>,
        name: String,
    },
    #[serde(rename = "fs-mkdir-result", rename_all = "camelCase")]
    FsMkdirResult {
        req_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    #[serde(rename = "file-offer", rename_all = "camelCase")]
    FileOffer {
        id: String,
        name: String,
        size: u64,
        #[serde(default)]
        target_dir: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        offset: Option<u64>,
    },
    #[serde(rename = "file-accept", rename_all = "camelCase")]
    FileAccept {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        offset: Option<u64>,
    },
    #[serde(rename = "file-reject", rename_all = "camelCase")]
    FileReject { id: String, reason: String },
    #[serde(rename = "file-end", rename_all = "camelCase")]
    FileEnd { id: String },
    #[serde(rename = "file-done", rename_all = "camelCase")]
    FileDone { id: String, path: String },
    #[serde(rename = "file-cancel", rename_all = "camelCase")]
    FileCancel { id: String, reason: String },
    #[serde(rename = "file-request", rename_all = "camelCase")]
    FileRequest {
        id: String,
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        offset: Option<u64>,
    },
    #[serde(rename = "file-ack", rename_all = "camelCase")]
    FileAck { id: String, bytes: u64 },
    #[serde(rename = "term-open", rename_all = "camelCase")]
    TermOpen {
        id: String,
        cols: u16,
        rows: u16,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<String>,
    },
    #[serde(rename = "term-ready", rename_all = "camelCase")]
    TermReady {
        id: String,
        ok: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        shell: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    #[serde(rename = "term-resize", rename_all = "camelCase")]
    TermResize { id: String, cols: u16, rows: u16 },
    #[serde(rename = "term-close", rename_all = "camelCase")]
    TermClose { id: String },
    #[serde(rename = "term-exit", rename_all = "camelCase")]
    TermExit {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        exit_code: Option<i32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    #[serde(rename = "screen-lock-state", rename_all = "camelCase")]
    ScreenLockState {
        locked: bool,
        can_unlock: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        requires_service: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        remaining_attempts: Option<u8>,
    },
    #[serde(rename = "unlock-os", rename_all = "camelCase")]
    UnlockOs {
        password: String,
    },
    #[serde(rename = "unlock-os-result", rename_all = "camelCase")]
    UnlockOsResult {
        ok: bool,
        locked: bool,
        remaining_attempts: u8,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    #[serde(rename = "wake-display")]
    WakeDisplay,
    #[serde(rename = "host-auth-dialog-state", rename_all = "camelCase")]
    HostAuthDialogState {
        active: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        dialog_id: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        owner: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        width: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        height: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        image_jpeg_base64: Option<String>,
        can_interact: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        screen_recording_permitted: Option<bool>,
    },
    #[serde(rename = "host-auth-dialog-action", rename_all = "camelCase")]
    HostAuthDialogAction {
        req_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        dialog_id: Option<u32>,
        op: HostAuthDialogOp,
    },
    #[serde(rename = "host-auth-dialog-action-result", rename_all = "camelCase")]
    HostAuthDialogActionResult {
        req_id: String,
        ok: bool,
        active: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    #[serde(rename = "ping", rename_all = "camelCase")]
    Ping { ts: f64 },
    #[serde(rename = "pong", rename_all = "camelCase")]
    Pong { ts: f64 },
    #[serde(rename = "notice", rename_all = "camelCase")]
    Notice {
        level: NoticeLevel,
        code: String,
        text: String,
    },
    #[serde(rename = "hangup", rename_all = "camelCase")]
    Hangup {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "t")]
pub enum FileMsg {
    #[serde(rename = "file-offer", rename_all = "camelCase")]
    FileOffer {
        id: String,
        name: String,
        size: u64,
        #[serde(default)]
        target_dir: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        offset: Option<u64>,
    },
    #[serde(rename = "file-accept", rename_all = "camelCase")]
    FileAccept {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        offset: Option<u64>,
    },
    #[serde(rename = "file-reject", rename_all = "camelCase")]
    FileReject { id: String, reason: String },
    #[serde(rename = "file-end", rename_all = "camelCase")]
    FileEnd { id: String },
    #[serde(rename = "file-done", rename_all = "camelCase")]
    FileDone { id: String, path: String },
    #[serde(rename = "file-cancel", rename_all = "camelCase")]
    FileCancel { id: String, reason: String },
    #[serde(rename = "file-request", rename_all = "camelCase")]
    FileRequest {
        id: String,
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        offset: Option<u64>,
    },
    #[serde(rename = "file-ack", rename_all = "camelCase")]
    FileAck { id: String, bytes: u64 },
}

impl From<FileMsg> for DirectControlMsg {
    fn from(msg: FileMsg) -> Self {
        match msg {
            FileMsg::FileOffer {
                id,
                name,
                size,
                target_dir,
                offset,
            } => Self::FileOffer {
                id,
                name,
                size,
                target_dir,
                offset,
            },
            FileMsg::FileAccept { id, offset } => Self::FileAccept { id, offset },
            FileMsg::FileReject { id, reason } => Self::FileReject { id, reason },
            FileMsg::FileEnd { id } => Self::FileEnd { id },
            FileMsg::FileDone { id, path } => Self::FileDone { id, path },
            FileMsg::FileCancel { id, reason } => Self::FileCancel { id, reason },
            FileMsg::FileRequest { id, path, offset } => Self::FileRequest { id, path, offset },
            FileMsg::FileAck { id, bytes } => Self::FileAck { id, bytes },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PenPhase {
    Hover,
    Down,
    Move,
    Up,
    Cancel,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t")]
pub enum InputEvent {
    #[serde(rename = "mm")]
    MouseMove { x: f64, y: f64 },
    #[serde(rename = "mr")]
    MouseRel { dx: f64, dy: f64 },
    #[serde(rename = "md")]
    MouseDown { b: u8 },
    #[serde(rename = "mu")]
    MouseUp { b: u8 },
    #[serde(rename = "wh")]
    Wheel { dx: f64, dy: f64 },
    #[serde(rename = "kd")]
    KeyDown { code: String },
    #[serde(rename = "ku")]
    KeyUp { code: String },
    #[serde(rename = "tx")]
    TypeText { text: String },
    #[serde(rename = "pen", rename_all = "camelCase")]
    Pen {
        phase: PenPhase,
        x: f64,
        y: f64,
        pressure: f32,
        tilt_x: i8,
        tilt_y: i8,
        twist: u16,
        eraser: bool,
        barrel: bool,
    },
    #[serde(rename = "reset")]
    Reset,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VideoFrameHeader {
    pub codec: u8,
    pub frame_seq: u32,
    pub width: u16,
    pub height: u16,
    pub ts_ms: u64,
}

impl VideoFrameHeader {
    pub const LEN: usize = 17;

    pub fn encode(&self) -> [u8; Self::LEN] {
        let mut out = [0u8; Self::LEN];
        out[0] = self.codec;
        out[1..5].copy_from_slice(&self.frame_seq.to_be_bytes());
        out[5..7].copy_from_slice(&self.width.to_be_bytes());
        out[7..9].copy_from_slice(&self.height.to_be_bytes());
        out[9..17].copy_from_slice(&self.ts_ms.to_be_bytes());
        out
    }

    pub fn encode_frame(&self, image_bytes: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(Self::LEN + image_bytes.len());
        out.extend_from_slice(&self.encode());
        out.extend_from_slice(image_bytes);
        out
    }

    pub fn decode(buf: &[u8]) -> Result<(Self, &[u8]), ProtocolError> {
        let Some((hdr, tail)) = buf.split_at_checked(Self::LEN) else {
            return Err(ProtocolError::InvalidWireHeader(
                "video frame shorter than 17-byte header",
            ));
        };
        let codec = hdr[0];
        if !matches!(
            codec,
            VIDEO_CODEC_JPEG | VIDEO_CODEC_PNG | VIDEO_CODEC_TILED | VIDEO_CODEC_H264
        ) {
            return Err(ProtocolError::InvalidWireHeader("unsupported video codec"));
        }
        let frame_seq = u32::from_be_bytes([hdr[1], hdr[2], hdr[3], hdr[4]]);
        let width = u16::from_be_bytes([hdr[5], hdr[6]]);
        let height = u16::from_be_bytes([hdr[7], hdr[8]]);
        let ts_ms = u64::from_be_bytes([
            hdr[9], hdr[10], hdr[11], hdr[12], hdr[13], hdr[14], hdr[15], hdr[16],
        ]);
        Ok((
            Self {
                codec,
                frame_seq,
                width,
                height,
                ts_ms,
            },
            tail,
        ))
    }
}

pub fn encode_h264_video_payload(flags: u8, annex_b: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(1 + annex_b.len());
    out.push(flags);
    out.extend_from_slice(annex_b);
    out
}

pub fn scan_annex_b_nal_types(annex_b: &[u8]) -> Vec<u8> {
    let mut types = Vec::new();
    let len = annex_b.len();
    let mut i = 0usize;
    while i + 3 < len {
        if annex_b[i] == 0 && annex_b[i + 1] == 0 {
            if annex_b[i + 2] == 1 {
                types.push(annex_b[i + 3] & 0x1f);
                i += 4;
                continue;
            }
            if i + 4 < len && annex_b[i + 2] == 0 && annex_b[i + 3] == 1 {
                types.push(annex_b[i + 4] & 0x1f);
                i += 5;
                continue;
            }
        }
        i += 1;
    }
    types
}

pub fn decode_h264_video_payload(buf: &[u8]) -> Result<(u8, &[u8]), ProtocolError> {
    let Some((&flags, annex_b)) = buf.split_first() else {
        return Err(ProtocolError::InvalidWireHeader("empty H.264 video payload"));
    };
    let starts_with_sc = annex_b.starts_with(&[0, 0, 0, 1]) || annex_b.starts_with(&[0, 0, 1]);
    if !starts_with_sc || annex_b.len() < 4 {
        return Err(ProtocolError::InvalidWireHeader(
            "H.264 payload must begin with Annex-B start code",
        ));
    }
    let nal_types = scan_annex_b_nal_types(annex_b);
    if nal_types.is_empty() || nal_types.contains(&0) {
        return Err(ProtocolError::InvalidWireHeader(
            "H.264 payload contains no valid Annex-B NAL units",
        ));
    }
    if (flags & H264_FLAG_KEYFRAME) != 0 {
        let sps_pos = nal_types.iter().position(|&t| t == 7);
        let pps_pos = nal_types.iter().position(|&t| t == 8);
        let idr_pos = nal_types.iter().position(|&t| t == 5);
        match (sps_pos, pps_pos, idr_pos) {
            (Some(s), Some(p), Some(idr)) if s < idr && p < idr => {}
            _ => {
                return Err(ProtocolError::InvalidWireHeader(
                    "H.264 keyframe must include SPS and PPS before IDR",
                ));
            }
        }
    }
    Ok((flags, annex_b))
}

pub const MAX_TILED_VIDEO_RECTS: usize = 4096;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoTileRect {
    pub x: u16,
    pub y: u16,
    pub w: u16,
    pub h: u16,
    pub codec: u8, // VIDEO_CODEC_JPEG (1) or VIDEO_CODEC_PNG (2)
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TiledVideoPayload {
    pub flags: u8,
    pub tiles: Vec<VideoTileRect>,
}

impl TiledVideoPayload {
    pub fn encode(&self) -> Vec<u8> {
        let count = self.tiles.len().min(usize::from(u16::MAX));
        let total_bytes: usize = 3 + self
            .tiles
            .iter()
            .take(count)
            .map(|t| 13 + t.bytes.len())
            .sum::<usize>();
        let mut out = Vec::with_capacity(total_bytes);
        out.push(self.flags);
        out.extend_from_slice(&(count as u16).to_be_bytes());
        for tile in self.tiles.iter().take(count) {
            out.extend_from_slice(&tile.x.to_be_bytes());
            out.extend_from_slice(&tile.y.to_be_bytes());
            out.extend_from_slice(&tile.w.to_be_bytes());
            out.extend_from_slice(&tile.h.to_be_bytes());
            out.push(tile.codec);
            out.extend_from_slice(&(tile.bytes.len() as u32).to_be_bytes());
            out.extend_from_slice(&tile.bytes);
        }
        out
    }

    pub fn decode(buf: &[u8], frame_w: u16, frame_h: u16) -> Result<Self, ProtocolError> {
        if buf.len() < 3 {
            return Err(ProtocolError::InvalidWireHeader(
                "tiled video payload shorter than 3-byte header",
            ));
        }
        let flags = buf[0];
        let rect_count = usize::from(u16::from_be_bytes([buf[1], buf[2]]));
        if rect_count > MAX_TILED_VIDEO_RECTS {
            return Err(ProtocolError::InvalidWireHeader(
                "tiled video rect_count exceeds 4096",
            ));
        }
        let mut tiles = Vec::with_capacity(rect_count);
        let mut offset = 3usize;
        for _ in 0..rect_count {
            if buf.len() - offset < 13 {
                return Err(ProtocolError::InvalidWireHeader(
                    "truncated tiled video rect header",
                ));
            }
            let x = u16::from_be_bytes(buf[offset..offset + 2].try_into().unwrap());
            let y = u16::from_be_bytes(buf[offset + 2..offset + 4].try_into().unwrap());
            let w = u16::from_be_bytes(buf[offset + 4..offset + 6].try_into().unwrap());
            let h = u16::from_be_bytes(buf[offset + 6..offset + 8].try_into().unwrap());
            let codec = buf[offset + 8];
            let data_len =
                u32::from_be_bytes(buf[offset + 9..offset + 13].try_into().unwrap()) as usize;
            offset += 13;

            if w == 0 || u32::from(x) + u32::from(w) > u32::from(frame_w) {
                return Err(ProtocolError::InvalidWireHeader(
                    "tiled video rect horizontal bounds invalid",
                ));
            }
            if h == 0 || u32::from(y) + u32::from(h) > u32::from(frame_h) {
                return Err(ProtocolError::InvalidWireHeader(
                    "tiled video rect vertical bounds invalid",
                ));
            }
            if codec != VIDEO_CODEC_JPEG && codec != VIDEO_CODEC_PNG {
                return Err(ProtocolError::InvalidWireHeader(
                    "unsupported tiled video rect codec",
                ));
            }
            if buf.len() - offset < data_len {
                return Err(ProtocolError::InvalidWireHeader(
                    "truncated tiled video rect payload",
                ));
            }
            let bytes = buf[offset..offset + data_len].to_vec();
            offset += data_len;
            tiles.push(VideoTileRect {
                x,
                y,
                w,
                h,
                codec,
                bytes,
            });
        }
        if offset != buf.len() {
            return Err(ProtocolError::InvalidWireHeader(
                "trailing bytes in tiled video payload",
            ));
        }
        Ok(Self { flags, tiles })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileChunkHeader {
    pub id: String,
    pub offset: u64,
}

impl FileChunkHeader {
    pub fn encode(&self) -> Result<Vec<u8>, ProtocolError> {
        let id_bytes = self.id.as_bytes();
        if id_bytes.is_empty() || id_bytes.len() > usize::from(u8::MAX) {
            return Err(ProtocolError::InvalidWireHeader(
                "file chunk id length must be 1..=255 bytes",
            ));
        }
        let mut out = Vec::with_capacity(1 + id_bytes.len() + 8);
        out.push(id_bytes.len() as u8);
        out.extend_from_slice(id_bytes);
        out.extend_from_slice(&self.offset.to_be_bytes());
        Ok(out)
    }

    pub fn encode_chunk(&self, bytes: &[u8]) -> Result<Vec<u8>, ProtocolError> {
        let mut out = self.encode()?;
        out.extend_from_slice(bytes);
        Ok(out)
    }

    pub fn decode(buf: &[u8]) -> Result<(Self, &[u8]), ProtocolError> {
        if buf.is_empty() {
            return Err(ProtocolError::InvalidWireHeader("empty file chunk frame"));
        }
        let id_len = usize::from(buf[0]);
        if id_len == 0 || buf.len() < 1 + id_len + 8 {
            return Err(ProtocolError::InvalidWireHeader(
                "truncated file chunk header",
            ));
        }
        let id = std::str::from_utf8(&buf[1..1 + id_len])
            .map_err(|_| ProtocolError::InvalidWireHeader("non-UTF8 file chunk id"))?
            .to_string();
        let offset = u64::from_be_bytes(buf[1 + id_len..1 + id_len + 8].try_into().unwrap());
        Ok((Self { id, offset }, &buf[1 + id_len + 8..]))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScreenshotChunkHeader {
    pub req_id: String,
    pub chunk_idx: u16,
    pub total_chunks: u16,
    pub width: u16,
    pub height: u16,
}

impl ScreenshotChunkHeader {
    pub fn encode(&self) -> Result<Vec<u8>, ProtocolError> {
        let id_bytes = self.req_id.as_bytes();
        if id_bytes.is_empty() || id_bytes.len() > usize::from(u8::MAX) {
            return Err(ProtocolError::InvalidWireHeader(
                "screenshot req_id length must be 1..=255 bytes",
            ));
        }
        if self.total_chunks == 0 || self.chunk_idx >= self.total_chunks {
            return Err(ProtocolError::InvalidWireHeader(
                "screenshot chunk_idx out of bounds for total_chunks",
            ));
        }
        let mut out = Vec::with_capacity(1 + id_bytes.len() + 8);
        out.push(id_bytes.len() as u8);
        out.extend_from_slice(id_bytes);
        out.extend_from_slice(&self.chunk_idx.to_be_bytes());
        out.extend_from_slice(&self.total_chunks.to_be_bytes());
        out.extend_from_slice(&self.width.to_be_bytes());
        out.extend_from_slice(&self.height.to_be_bytes());
        Ok(out)
    }

    pub fn encode_chunk(&self, png_slice: &[u8]) -> Result<Vec<u8>, ProtocolError> {
        let mut out = self.encode()?;
        out.extend_from_slice(png_slice);
        Ok(out)
    }

    pub fn decode(buf: &[u8]) -> Result<(Self, &[u8]), ProtocolError> {
        if buf.is_empty() {
            return Err(ProtocolError::InvalidWireHeader(
                "empty screenshot chunk frame",
            ));
        }
        let id_len = usize::from(buf[0]);
        if id_len == 0 || buf.len() < 1 + id_len + 8 {
            return Err(ProtocolError::InvalidWireHeader(
                "truncated screenshot chunk header",
            ));
        }
        let req_id = std::str::from_utf8(&buf[1..1 + id_len])
            .map_err(|_| ProtocolError::InvalidWireHeader("non-UTF8 screenshot req_id"))?
            .to_string();
        let tail = &buf[1 + id_len..];
        let chunk_idx = u16::from_be_bytes(tail[0..2].try_into().unwrap());
        let total_chunks = u16::from_be_bytes(tail[2..4].try_into().unwrap());
        if total_chunks == 0 || chunk_idx >= total_chunks {
            return Err(ProtocolError::InvalidWireHeader(
                "invalid screenshot chunk bounds",
            ));
        }
        let width = u16::from_be_bytes(tail[4..6].try_into().unwrap());
        let height = u16::from_be_bytes(tail[6..8].try_into().unwrap());
        Ok((
            Self {
                req_id,
                chunk_idx,
                total_chunks,
                width,
                height,
            },
            &tail[8..],
        ))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalDataHeader {
    pub id: String,
}

impl TerminalDataHeader {
    pub fn encode(&self, out: &mut Vec<u8>) -> Result<(), ProtocolError> {
        let id_bytes = self.id.as_bytes();
        let Ok(id_len) = u8::try_from(id_bytes.len()) else {
            return Err(ProtocolError::InvalidWireHeader(
                "terminal id length must be 1..=255 bytes",
            ));
        };
        if id_len == 0 {
            return Err(ProtocolError::InvalidWireHeader(
                "terminal id length must be 1..=255 bytes",
            ));
        }
        out.reserve(1 + id_bytes.len());
        out.push(id_len);
        out.extend_from_slice(id_bytes);
        Ok(())
    }

    pub fn encode_frame(&self, bytes: &[u8]) -> Result<Vec<u8>, ProtocolError> {
        let id_len = self.id.len();
        if id_len == 0 || id_len > usize::from(u8::MAX) {
            return Err(ProtocolError::InvalidWireHeader(
                "terminal id length must be 1..=255 bytes",
            ));
        }
        let total = 1usize
            .checked_add(id_len)
            .and_then(|n| n.checked_add(bytes.len()))
            .ok_or(ProtocolError::InvalidWireHeader(
                "terminal data frame exceeds addressable size",
            ))?;
        let mut out = Vec::with_capacity(total);
        self.encode(&mut out)?;
        out.extend_from_slice(bytes);
        Ok(out)
    }

    pub fn decode(buf: &[u8]) -> Result<(Self, &[u8]), ProtocolError> {
        let Some(&raw_len) = buf.first() else {
            return Err(ProtocolError::InvalidWireHeader("empty terminal data frame"));
        };
        let id_len = usize::from(raw_len);
        if id_len == 0 || buf.len() < 1 + id_len {
            return Err(ProtocolError::InvalidWireHeader(
                "truncated terminal data header",
            ));
        }
        let id = std::str::from_utf8(&buf[1..1 + id_len])
            .map_err(|_| ProtocolError::InvalidWireHeader("non-UTF8 terminal id"))?
            .to_string();
        Ok((Self { id }, &buf[1 + id_len..]))
    }
}

pub fn encode_json_vec<T: Serialize>(value: &T) -> Result<Vec<u8>, ProtocolError> {
    serde_json::to_vec(value).map_err(|e| ProtocolError::InvalidJson(e.to_string()))
}

pub fn decode_json_slice<'a, T: Deserialize<'a>>(bytes: &'a [u8]) -> Result<T, ProtocolError> {
    serde_json::from_slice(bytes).map_err(|e| ProtocolError::InvalidJson(e.to_string()))
}

fn is_windows_reserved_stem(stem: &str) -> bool {
    let upper = stem.to_ascii_uppercase();
    matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (upper.len() == 4
            && (upper.starts_with("COM") || upper.starts_with("LPT"))
            && matches!(upper.as_bytes()[3], b'1'..=b'9'))
}

pub fn truncate_utf8_bytes(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

pub fn sanitize_file_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or("");
    let replaced: String = base
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '|' | '?' | '*' => '_',
            c if c <= '\u{001f}' => '_',
            c => c,
        })
        .collect();
    let trimmed = replaced.trim_end_matches(['.', ' ']).trim();
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        return "file".to_string();
    }
    let stem = trimmed.split('.').next().unwrap_or(trimmed);
    let mut cleaned = if is_windows_reserved_stem(stem) {
        format!("_{trimmed}")
    } else {
        trimmed.to_string()
    };
    if cleaned.len() > 255 {
        let truncated_len = truncate_utf8_bytes(&cleaned, 255).len();
        cleaned.truncate(truncated_len);
    }
    cleaned
}

pub fn is_valid_clipboard_image_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipboardImageChunkHeader {
    pub id: String,
    pub chunk_index: u16,
    pub total_chunks: u16,
}

impl ClipboardImageChunkHeader {
    pub fn encode(&self, data: &[u8]) -> Result<Vec<u8>, WireError> {
        if !is_valid_clipboard_image_id(&self.id) {
            return Err(ProtocolError::InvalidWireHeader(
                "clipboard image id must be 1..=64 ASCII [A-Za-z0-9_-] bytes",
            ));
        }
        if self.total_chunks == 0 || self.total_chunks > CLIPBOARD_IMAGE_MAX_CHUNKS {
            return Err(ProtocolError::InvalidWireHeader(
                "clipboard image total_chunks out of bounds",
            ));
        }
        if self.chunk_index >= self.total_chunks {
            return Err(ProtocolError::InvalidWireHeader(
                "clipboard image chunk_index >= total_chunks",
            ));
        }
        if data.is_empty() || data.len() > CLIPBOARD_IMAGE_SLICE_BYTES {
            return Err(ProtocolError::InvalidWireHeader(
                "clipboard image slice length out of bounds",
            ));
        }
        let id_bytes = self.id.as_bytes();
        let id_len = u8::try_from(id_bytes.len()).map_err(|_| {
            ProtocolError::InvalidWireHeader("clipboard image id length exceeds u8")
        })?;
        let mut out = Vec::with_capacity(1 + id_bytes.len() + 4 + data.len());
        out.push(id_len);
        out.extend_from_slice(id_bytes);
        out.extend_from_slice(&self.chunk_index.to_be_bytes());
        out.extend_from_slice(&self.total_chunks.to_be_bytes());
        out.extend_from_slice(data);
        Ok(out)
    }

    pub fn decode(buf: &[u8]) -> Result<(Self, &[u8]), WireError> {
        let Some(&raw_len) = buf.first() else {
            return Err(ProtocolError::InvalidWireHeader(
                "empty clipboard image chunk frame",
            ));
        };
        let id_len = usize::from(raw_len);
        if id_len == 0 || id_len > 64 || buf.len() < 1 + id_len + 4 {
            return Err(ProtocolError::InvalidWireHeader(
                "invalid clipboard image chunk header length",
            ));
        }
        let id = std::str::from_utf8(&buf[1..1 + id_len])
            .map_err(|_| ProtocolError::InvalidWireHeader("non-UTF8 clipboard image id"))?;
        if !is_valid_clipboard_image_id(id) {
            return Err(ProtocolError::InvalidWireHeader(
                "clipboard image id contains disallowed characters",
            ));
        }
        let tail = &buf[1 + id_len..];
        let [ci0, ci1, tc0, tc1, slice @ ..] = tail else {
            return Err(ProtocolError::InvalidWireHeader(
                "truncated clipboard image chunk header",
            ));
        };
        let chunk_index = u16::from_be_bytes([*ci0, *ci1]);
        let total_chunks = u16::from_be_bytes([*tc0, *tc1]);
        if total_chunks == 0
            || total_chunks > CLIPBOARD_IMAGE_MAX_CHUNKS
            || chunk_index >= total_chunks
        {
            return Err(ProtocolError::InvalidWireHeader(
                "invalid clipboard image chunk bounds",
            ));
        }
        if slice.is_empty() || slice.len() > CLIPBOARD_IMAGE_SLICE_BYTES {
            return Err(ProtocolError::InvalidWireHeader(
                "clipboard image slice length out of bounds",
            ));
        }
        Ok((
            Self {
                id: id.to_string(),
                chunk_index,
                total_chunks,
            },
            slice,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipboard_image_control_json_roundtrip_matches_camel_case_wire_contract() {
        let start = DirectControlMsg::ClipboardImageStart {
            id: "img_01-AB".to_string(),
            mime: ClipboardImageMime::Png,
            total_bytes: 131_072,
            total_chunks: 2,
        };
        let start_json = serde_json::to_string(&start).unwrap();
        assert_eq!(
            start_json,
            r#"{"t":"clipboard-image-start","id":"img_01-AB","mime":"image/png","totalBytes":131072,"totalChunks":2}"#
        );
        let decoded_start: DirectControlMsg = serde_json::from_str(&start_json).unwrap();
        assert_eq!(decoded_start, start);

        let jpeg_json = r#"{"t":"clipboard-image-start","id":"j1","mime":"image/jpeg","totalBytes":12,"totalChunks":1}"#;
        assert_eq!(
            serde_json::from_str::<DirectControlMsg>(jpeg_json).unwrap(),
            DirectControlMsg::ClipboardImageStart {
                id: "j1".to_string(),
                mime: ClipboardImageMime::Jpeg,
                total_bytes: 12,
                total_chunks: 1,
            }
        );

        let ok_res = DirectControlMsg::ClipboardImageResult {
            id: "img_01-AB".to_string(),
            ok: true,
            error: None,
        };
        let ok_json = serde_json::to_string(&ok_res).unwrap();
        assert_eq!(
            ok_json,
            r#"{"t":"clipboard-image-result","id":"img_01-AB","ok":true}"#
        );
        assert_eq!(
            serde_json::from_str::<DirectControlMsg>(&ok_json).unwrap(),
            ok_res
        );

        let err_res = DirectControlMsg::ClipboardImageResult {
            id: "img_01-AB".to_string(),
            ok: false,
            error: Some("clipboard_disabled".to_string()),
        };
        let err_json = serde_json::to_string(&err_res).unwrap();
        assert_eq!(
            err_json,
            r#"{"t":"clipboard-image-result","id":"img_01-AB","ok":false,"error":"clipboard_disabled"}"#
        );
        assert_eq!(
            serde_json::from_str::<DirectControlMsg>(&err_json).unwrap(),
            err_res
        );
    }

    #[test]
    fn clipboard_image_chunk_header_binary_roundtrip_and_bounds() {
        let hdr = ClipboardImageChunkHeader {
            id: "clip_9-Z".to_string(),
            chunk_index: 3,
            total_chunks: 10,
        };
        let payload = [0x89u8, 0x50, 0x4E, 0x47, 0x0D];
        let frame = hdr.encode(&payload).unwrap();

        assert_eq!(frame[0], 8);
        assert_eq!(&frame[1..9], b"clip_9-Z");
        assert_eq!(&frame[9..11], &3u16.to_be_bytes());
        assert_eq!(&frame[11..13], &10u16.to_be_bytes());
        assert_eq!(&frame[13..], &payload);

        let (decoded, slice) = ClipboardImageChunkHeader::decode(&frame).unwrap();
        assert_eq!(decoded, hdr);
        assert_eq!(slice, &payload);

        // Reject invalid id characters, empty/oversized slice, and out-of-bounds chunk_index.
        assert!(ClipboardImageChunkHeader {
            id: "bad/id".to_string(),
            chunk_index: 0,
            total_chunks: 1,
        }
        .encode(&[1])
        .is_err());
        assert!(ClipboardImageChunkHeader {
            id: "a".repeat(65),
            chunk_index: 0,
            total_chunks: 1,
        }
        .encode(&[1])
        .is_err());
        assert!(hdr.encode(&[]).is_err());
        assert!(hdr.encode(&vec![0u8; CLIPBOARD_IMAGE_SLICE_BYTES + 1]).is_err());
        assert!(ClipboardImageChunkHeader {
            id: "ok".to_string(),
            chunk_index: 2,
            total_chunks: 2,
        }
        .encode(&[1])
        .is_err());
        assert!(ClipboardImageChunkHeader::decode(&frame[..13]).is_err());
    }

    #[test]
    fn wake_display_control_json_roundtrip() {
        let json = serde_json::to_string(&DirectControlMsg::WakeDisplay).unwrap();
        assert_eq!(json, r#"{"t":"wake-display"}"#);
        let decoded: DirectControlMsg = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, DirectControlMsg::WakeDisplay);
    }

    #[test]
    fn terminal_data_header_encode_frame_rejects_oversized_or_empty_id_before_alloc() {
        let empty = TerminalDataHeader { id: String::new() };
        assert!(empty.encode_frame(b"hello").is_err());

        let max_valid = TerminalDataHeader {
            id: "t".repeat(usize::from(u8::MAX)),
        };
        let encoded = max_valid.encode_frame(b"ok").unwrap();
        let (decoded, payload) = TerminalDataHeader::decode(&encoded).unwrap();
        assert_eq!(decoded, max_valid);
        assert_eq!(payload, b"ok");

        let oversized = TerminalDataHeader {
            id: "x".repeat(usize::from(u8::MAX) + 1),
        };
        assert!(oversized.encode_frame(b"hello").is_err());
    }

    #[test]
    fn stream_caps_output_scale_permille_roundtrips_and_omits_when_none() {
        let legacy_json = r#"{"t":"stream-caps","tiledCodec":true,"maxInflight":6,"losslessSettle":true,"cursorShape":true,"textFocus":false}"#;
        let decoded: DirectControlMsg = serde_json::from_str(legacy_json).unwrap();
        assert_eq!(
            decoded,
            DirectControlMsg::StreamCaps {
                tiled_codec: true,
                h264_codec: false,
                max_inflight: 6,
                lossless_settle: true,
                cursor_shape: true,
                text_focus: false,
                output_scale_permille: None,
            }
        );
        let serialized_none = serde_json::to_string(&decoded).unwrap();
        assert!(!serialized_none.contains("outputScalePermille"));

        let scaled = DirectControlMsg::StreamCaps {
            tiled_codec: true,
            h264_codec: true,
            max_inflight: 6,
            lossless_settle: true,
            cursor_shape: true,
            text_focus: true,
            output_scale_permille: Some(500),
        };
        let serialized_some = serde_json::to_string(&scaled).unwrap();
        assert!(serialized_some.contains(r#""outputScalePermille":500"#));
        assert_eq!(
            serde_json::from_str::<DirectControlMsg>(&serialized_some).unwrap(),
            scaled
        );
    }

    #[test]
    fn file_resume_offset_and_clipboard_image_pull_roundtrip_backward_compatibly() {
        let pull = DirectControlMsg::ClipboardImagePull {
            req_id: "img_pull_1".to_string(),
        };
        let pull_json = serde_json::to_string(&pull).unwrap();
        assert_eq!(
            pull_json,
            r#"{"t":"clipboard-image-pull","reqId":"img_pull_1"}"#
        );
        assert_eq!(
            serde_json::from_str::<DirectControlMsg>(&pull_json).unwrap(),
            pull
        );

        let legacy_offer = r#"{"t":"file-offer","id":"f1","name":"a.bin","size":1024,"targetDir":null}"#;
        let parsed_legacy: FileMsg = serde_json::from_str(legacy_offer).unwrap();
        assert_eq!(
            parsed_legacy,
            FileMsg::FileOffer {
                id: "f1".to_string(),
                name: "a.bin".to_string(),
                size: 1024,
                target_dir: None,
                offset: None,
            }
        );
        assert!(!serde_json::to_string(&parsed_legacy).unwrap().contains("offset"));

        let resumed_offer = FileMsg::FileOffer {
            id: "f1".to_string(),
            name: "a.bin".to_string(),
            size: 1024,
            target_dir: Some("sub".to_string()),
            offset: Some(512),
        };
        let resumed_json = serde_json::to_string(&resumed_offer).unwrap();
        assert!(resumed_json.contains(r#""offset":512"#));
        assert_eq!(
            serde_json::from_str::<FileMsg>(&resumed_json).unwrap(),
            resumed_offer
        );
        assert_eq!(
            DirectControlMsg::from(resumed_offer),
            DirectControlMsg::FileOffer {
                id: "f1".to_string(),
                name: "a.bin".to_string(),
                size: 1024,
                target_dir: Some("sub".to_string()),
                offset: Some(512),
            }
        );

        let accept = DirectControlMsg::FileAccept {
            id: "f1".to_string(),
            offset: Some(512),
        };
        let accept_json = serde_json::to_string(&accept).unwrap();
        assert_eq!(accept_json, r#"{"t":"file-accept","id":"f1","offset":512}"#);
        assert_eq!(
            serde_json::from_str::<DirectControlMsg>(r#"{"t":"file-accept","id":"f1"}"#).unwrap(),
            DirectControlMsg::FileAccept {
                id: "f1".to_string(),
                offset: None,
            }
        );

        let req = DirectControlMsg::FileRequest {
            id: "d1".to_string(),
            path: "folder".to_string(),
            offset: Some(256),
        };
        let req_json = serde_json::to_string(&req).unwrap();
        assert_eq!(
            req_json,
            r#"{"t":"file-request","id":"d1","path":"folder","offset":256}"#
        );
        assert_eq!(
            serde_json::from_str::<DirectControlMsg>(&req_json).unwrap(),
            req
        );
    }

    #[test]
    fn hello_client_info_host_fingerprint_roundtrip_and_validation() {
        // Legacy client without hostFingerprint
        let legacy_json = r#"{"id":"0123456789abcdef","name":"Legacy","platform":"windows"}"#;
        let legacy: HelloClientInfo = serde_json::from_str(legacy_json).unwrap();
        assert_eq!(legacy.host_fingerprint, None);
        let serialized_legacy = serde_json::to_string(&legacy).unwrap();
        assert!(!serialized_legacy.contains("hostFingerprint"));

        // Explicit null hostFingerprint treated as None
        let null_json = r#"{"id":"0123456789abcdef","name":"Web","platform":"web","hostFingerprint":null}"#;
        let parsed_null: HelloClientInfo = serde_json::from_str(null_json).unwrap();
        assert_eq!(parsed_null.host_fingerprint, None);

        // Uppercase + whitespace normalized to lowercase 16-hex
        let upper_json = r#"{"id":"0123456789abcdef","name":"Desktop","platform":"macos","hostFingerprint":"  AABBCCDD11223344 "}"#;
        let parsed_upper: HelloClientInfo = serde_json::from_str(upper_json).unwrap();
        assert_eq!(
            parsed_upper.host_fingerprint.as_deref(),
            Some("aabbccdd11223344")
        );
        assert_eq!(
            parsed_upper.normalized_host_fingerprint().as_deref(),
            Some("aabbccdd11223344")
        );
        let serialized_upper = serde_json::to_string(&parsed_upper).unwrap();
        assert!(serialized_upper.contains(r#""hostFingerprint":"aabbccdd11223344""#));

        // Invalid hostFingerprint strings rejected
        for invalid in [
            r#"{"id":"0123456789abcdef","name":"Bad","platform":"linux","hostFingerprint":""}"#,
            r#"{"id":"0123456789abcdef","name":"Bad","platform":"linux","hostFingerprint":"short"}"#,
            r#"{"id":"0123456789abcdef","name":"Bad","platform":"linux","hostFingerprint":"zzzzzzzzzzzzzzzz"}"#,
            r#"{"id":"0123456789abcdef","name":"Bad","platform":"linux","hostFingerprint":"0123456789abcdef0"}"#,
        ] {
            assert!(
                serde_json::from_str::<HelloClientInfo>(invalid).is_err(),
                "expected invalid hostFingerprint to fail: {invalid}"
            );
        }
    }

    #[test]
    fn auth_fail_reason_loop_guard_variants_roundtrip() {
        let reciprocal = DirectControlMsg::AuthResult {
            ok: false,
            permissions: None,
            host_info: None,
            reason: Some(AuthFailReason::ReciprocalControl),
            retry: Some(false),
            remaining: None,
            resume_token: None,
        };
        let r_json = serde_json::to_string(&reciprocal).unwrap();
        assert!(r_json.contains(r#""reason":"reciprocal_control""#));
        assert_eq!(
            serde_json::from_str::<DirectControlMsg>(&r_json).unwrap(),
            reciprocal
        );

        let self_conn = DirectControlMsg::AuthResult {
            ok: false,
            permissions: None,
            host_info: None,
            reason: Some(AuthFailReason::SelfConnection),
            retry: Some(false),
            remaining: None,
            resume_token: None,
        };
        let s_json = serde_json::to_string(&self_conn).unwrap();
        assert!(s_json.contains(r#""reason":"self_connection""#));
        assert_eq!(
            serde_json::from_str::<DirectControlMsg>(&s_json).unwrap(),
            self_conn
        );
    }
}
