use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use iwr_protocol::{
    decode_base64, decode_base64_fixed, encode_base64, normalize_host_addr, AutoLockPolicy,
    CodecPreference, IdentityKeypair, KeyboardPopupMode, Permissions, Platform,
    PrivacyCurtainPolicy, QualityPreset, QualitySettings, TempPasswordPolicy, DEFAULT_DIRECT_PORT,
};
use rand::rngs::OsRng;
use rand::RngCore;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

pub const MAX_RECENTS: usize = 50;

static ATOMIC_TMP_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Language {
    #[default]
    #[serde(rename = "zh-CN")]
    ZhCn,
    #[serde(rename = "en")]
    En,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ThemeSetting {
    System,
    #[default]
    Light,
    Dark,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ScaleMode {
    #[default]
    Fit,
    Original,
    Stretch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum TouchMode {
    #[default]
    Touchpad,
    Touch,
    #[serde(alias = "snug")]
    Inertial,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum CloseBehavior {
    #[default]
    Ask,
    Minimize,
    Quit,
}

impl<'de> Deserialize<'de> for CloseBehavior {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let raw = Cow::<'de, str>::deserialize(deserializer)?;
        Ok(match raw.as_ref() {
            "minimize" => Self::Minimize,
            "quit" => Self::Quit,
            _ => Self::Ask,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcceptMethods {
    pub password: bool,
    pub approve: bool,
}

impl Default for AcceptMethods {
    fn default() -> Self {
        Self {
            password: true,
            approve: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ViewerSettings {
    pub scale_mode: ScaleMode,
    pub show_stats: bool,
    pub touch_mode: TouchMode,
    #[serde(default)]
    pub keyboard_popup_mode: KeyboardPopupMode,
    #[serde(default = "default_true")]
    pub shortcut_grab_enabled: bool,
}

impl Default for ViewerSettings {
    fn default() -> Self {
        Self {
            scale_mode: ScaleMode::default(),
            show_stats: false,
            touch_mode: TouchMode::default(),
            keyboard_popup_mode: KeyboardPopupMode::default(),
            shortcut_grab_enabled: true,
        }
    }
}

const fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    pub listen_port: u16,
    pub lan_discovery: bool,
    pub device_name: String,
    pub language: Language,
    pub theme: ThemeSetting,
    pub allow_incoming: bool,
    pub accept_methods: AcceptMethods,
    pub temp_password_policy: TempPasswordPolicy,
    pub permanent_password_set: bool,
    pub default_permissions: Permissions,
    pub quality: QualitySettings,
    pub auto_start: bool,
    pub share_audio: bool,
    pub clipboard_sync: bool,
    pub viewer: ViewerSettings,
    #[serde(default)]
    pub close_behavior: CloseBehavior,
    #[serde(default)]
    pub privacy_curtain: bool,
    #[serde(default)]
    pub privacy_curtain_policy: PrivacyCurtainPolicy,
    #[serde(default)]
    pub auto_lock_on_disconnect: AutoLockPolicy,
    #[serde(default = "default_true")]
    pub allow_remote_unlock: bool,
    #[serde(default = "default_true")]
    pub require_auth_for_saved_password: bool,
    #[serde(default)]
    pub saved_password_auth_migrated_v2: bool,
    #[serde(default)]
    pub migrated_audio_default_v3: bool,
    #[serde(default)]
    pub migrated_privacy_policy_v1: bool,
    #[serde(default)]
    pub migrated_auto_lock_policy_v1: bool,
    #[serde(default)]
    pub vdd_guide_seen: bool,
    #[serde(default)]
    pub vdd_banner_dismissed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_token: Option<String>,
}

impl Settings {
    pub fn with_default_device_name(device_name: impl Into<String>) -> Self {
        let name = device_name.into();
        let clean = sanitize_device_name(&name).unwrap_or_else(default_device_name);
        Self {
            listen_port: DEFAULT_DIRECT_PORT,
            lan_discovery: true,
            device_name: clean,
            language: Language::ZhCn,
            theme: ThemeSetting::Light,
            allow_incoming: true,
            accept_methods: AcceptMethods::default(),
            temp_password_policy: TempPasswordPolicy::AfterSession,
            permanent_password_set: false,
            default_permissions: Permissions::default(),
            quality: QualitySettings {
                preset: QualityPreset::Balanced,
                bitrate_kbps: None,
                fps: None,
                codec: CodecPreference::Auto,
            },
            auto_start: false,
            share_audio: true,
            clipboard_sync: true,
            viewer: ViewerSettings::default(),
            close_behavior: CloseBehavior::Ask,
            privacy_curtain: false,
            privacy_curtain_policy: PrivacyCurtainPolicy::Auto,
            auto_lock_on_disconnect: AutoLockPolicy::Auto,
            allow_remote_unlock: true,
            require_auth_for_saved_password: true,
            saved_password_auth_migrated_v2: true,
            migrated_audio_default_v3: true,
            migrated_privacy_policy_v1: true,
            migrated_auto_lock_policy_v1: true,
            vdd_guide_seen: false,
            vdd_banner_dismissed: false,
            relay_url: None,
            relay_token: None,
        }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self::with_default_device_name(default_device_name())
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcceptMethodsPatch {
    pub password: Option<bool>,
    pub approve: Option<bool>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionsPatch {
    pub control: Option<bool>,
    pub clipboard: Option<bool>,
    pub files: Option<bool>,
    pub audio: Option<bool>,
    pub terminal: Option<bool>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ViewerSettingsPatch {
    pub scale_mode: Option<ScaleMode>,
    pub show_stats: Option<bool>,
    pub touch_mode: Option<TouchMode>,
    pub keyboard_popup_mode: Option<KeyboardPopupMode>,
    pub shortcut_grab_enabled: Option<bool>,
}

fn deserialize_clearable_opt_string<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let opt = Option::<String>::deserialize(deserializer)?;
    Ok(Some(opt.unwrap_or_default()))
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsPatch {
    pub listen_port: Option<u16>,
    pub lan_discovery: Option<bool>,
    pub device_name: Option<String>,
    pub language: Option<Language>,
    pub theme: Option<ThemeSetting>,
    pub allow_incoming: Option<bool>,
    pub accept_methods: Option<AcceptMethodsPatch>,
    pub temp_password_policy: Option<TempPasswordPolicy>,
    pub default_permissions: Option<PermissionsPatch>,
    pub quality: Option<QualitySettings>,
    pub auto_start: Option<bool>,
    pub share_audio: Option<bool>,
    pub clipboard_sync: Option<bool>,
    pub viewer: Option<ViewerSettingsPatch>,
    pub close_behavior: Option<CloseBehavior>,
    pub privacy_curtain_policy: Option<PrivacyCurtainPolicy>,
    pub auto_lock_on_disconnect: Option<AutoLockPolicy>,
    pub allow_remote_unlock: Option<bool>,
    pub require_auth_for_saved_password: Option<bool>,
    pub vdd_guide_seen: Option<bool>,
    pub vdd_banner_dismissed: Option<bool>,
    #[serde(default, deserialize_with = "deserialize_clearable_opt_string")]
    pub relay_url: Option<String>,
    #[serde(default, deserialize_with = "deserialize_clearable_opt_string")]
    pub relay_token: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecentEntry {
    pub addr: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alt_addrs: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mac: Option<String>,
    pub name: String,
    pub platform: Platform,
    pub last_connected: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddressBookEntry {
    pub id: String,
    pub addr: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alt_addrs: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mac: Option<String>,
    pub alias: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platform: Option<Platform>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryData {
    #[serde(default)]
    pub recents: Vec<RecentEntry>,
    #[serde(default)]
    pub address_book: Vec<AddressBookEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EncryptedUnlockBlob {
    pub nonce_b64: String,
    pub ciphertext_b64: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecretsData {
    pub identity_secret_b64: String,
    pub client_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permanent_password: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_token: Option<String>,
    #[serde(default)]
    pub saved_passwords: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unlock_key_b64: Option<String>,
    #[cfg(windows)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unlock_key_dpapi_b64: Option<String>,
    #[serde(default)]
    pub saved_unlock_credentials: BTreeMap<String, EncryptedUnlockBlob>,
}

#[derive(Debug, Clone)]
pub struct SettingsUpdateOutcome {
    pub settings: Settings,
    pub port_changed: bool,
    pub previous_port: u16,
    pub theme_changed: bool,
}

fn sanitize_device_name(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut end = trimmed.len().min(64);
    while end > 0 && !trimmed.is_char_boundary(end) {
        end -= 1;
    }
    let capped = trimmed[..end].trim();
    if capped.is_empty() {
        None
    } else {
        Some(capped.to_string())
    }
}

fn normalize_opt_fingerprint(raw: Option<&str>) -> Option<String> {
    let s = raw?.trim();
    if (16..=64).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some(s.to_ascii_lowercase())
    } else {
        None
    }
}

fn zero_bytes_volatile(buf: &mut [u8]) {
    for slot in buf.iter_mut() {
        unsafe {
            std::ptr::write_volatile(slot, 0);
        }
    }
}

fn zero_value_strings(val: &mut serde_json::Value) {
    match val {
        serde_json::Value::String(s) => {
            // SAFETY: replacing bytes with `0u8` keeps valid UTF-8.
            let bytes = unsafe { s.as_bytes_mut() };
            zero_bytes_volatile(bytes);
        }
        serde_json::Value::Array(arr) => {
            for item in arr {
                zero_value_strings(item);
            }
        }
        serde_json::Value::Object(map) => {
            for (_, v) in map.iter_mut() {
                zero_value_strings(v);
            }
        }
        _ => {}
    }
}

fn load_unlock_key(secrets: &SecretsData) -> Option<[u8; 32]> {
    #[cfg(windows)]
    if let Some(key) = secrets
        .unlock_key_dpapi_b64
        .as_deref()
        .and_then(crate::dpapi::unprotect_unlock_key)
    {
        return Some(key);
    }
    secrets
        .unlock_key_b64
        .as_deref()
        .and_then(|s| decode_base64_fixed::<32>(s).ok())
}

fn store_unlock_key(secrets: &mut SecretsData, raw_key: &[u8; 32]) {
    #[cfg(windows)]
    {
        if let Ok(wrapped) = crate::dpapi::protect_unlock_key(raw_key) {
            secrets.unlock_key_dpapi_b64 = Some(wrapped);
            secrets.unlock_key_b64 = None;
            return;
        }
    }
    secrets.unlock_key_b64 = Some(encode_base64(raw_key));
}

fn decrypt_unlock_plaintext(secrets: &SecretsData, norm_fp: &str) -> Option<Vec<u8>> {
    let blob = secrets.saved_unlock_credentials.get(norm_fp)?;
    let mut key_bytes = load_unlock_key(secrets)?;
    let nonce_bytes = decode_base64_fixed::<12>(&blob.nonce_b64).ok()?;
    let ct_bytes = decode_base64(&blob.ciphertext_b64).ok()?;
    let cipher = ChaCha20Poly1305::new(Key::from_slice(&key_bytes));
    zero_bytes_volatile(&mut key_bytes);
    cipher
        .decrypt(
            Nonce::from_slice(&nonce_bytes),
            Payload {
                msg: &ct_bytes,
                aad: norm_fp.as_bytes(),
            },
        )
        .ok()
}

fn normalize_alt_addrs(raw: Option<Vec<String>>, primary: &str) -> Option<Vec<String>> {
    let list = raw?;
    let mut out = Vec::new();
    for item in list {
        if let Some(norm) = normalize_host_addr(&item, DEFAULT_DIRECT_PORT) {
            if norm != primary && !out.contains(&norm) {
                out.push(norm);
            }
        }
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

struct DeviceFields<'a> {
    addr: &'a mut String,
    alts: &'a mut Option<Vec<String>>,
    fp: &'a mut Option<String>,
    mac: &'a mut Option<String>,
}

trait SavedDevice {
    fn fields(&mut self) -> DeviceFields<'_>;
    fn absorb(&mut self, other: Self);
}

impl SavedDevice for RecentEntry {
    fn fields(&mut self) -> DeviceFields<'_> {
        DeviceFields {
            addr: &mut self.addr,
            alts: &mut self.alt_addrs,
            fp: &mut self.fingerprint,
            mac: &mut self.mac,
        }
    }

    fn absorb(&mut self, mut other: Self) {
        self.fields().merge(other.fields());
    }
}

impl SavedDevice for AddressBookEntry {
    fn fields(&mut self) -> DeviceFields<'_> {
        DeviceFields {
            addr: &mut self.addr,
            alts: &mut self.alt_addrs,
            fp: &mut self.fingerprint,
            mac: &mut self.mac,
        }
    }

    fn absorb(&mut self, mut other: Self) {
        self.fields().merge(other.fields());
        self.platform = self.platform.or(other.platform);
        self.note = self.note.take().or(other.note);
        if self.alias.is_empty() {
            self.alias = other.alias;
        }
    }
}

impl DeviceFields<'_> {
    fn normalize(&mut self) {
        if let Some(addr) = normalize_host_addr(self.addr, DEFAULT_DIRECT_PORT) {
            *self.addr = addr;
        }
        *self.alts = normalize_alt_addrs(self.alts.take(), self.addr);
        *self.fp = normalize_opt_fingerprint(self.fp.as_deref());
        *self.mac = self.mac.as_deref().and_then(iwr_lan::normalize_mac_addr);
    }

    fn matches(&self, other: &DeviceFields<'_>) -> bool {
        if self.fp.is_some() && other.fp.is_some() {
            return self.fp == other.fp;
        }
        std::iter::once(&*other.addr).chain(other.alts.iter().flatten()).any(|a| {
            a == self.addr || self.alts.as_ref().is_some_and(|alts| alts.contains(a))
        })
    }

    fn merge(self, other: DeviceFields<'_>) {
        if self.fp.is_none() {
            *self.fp = other.fp.take();
        }
        if self.mac.is_none() {
            *self.mac = other.mac.take();
        }
        let alts = self.alts.get_or_insert_with(Vec::new);
        alts.push(std::mem::take(other.addr));
        alts.extend(other.alts.take().into_iter().flatten());
        *self.alts = normalize_alt_addrs(self.alts.take(), self.addr);
    }

    fn sync(self, peer: &iwr_lan::LanPeer, recent: bool) {
        if let Some(mac) = peer.mac.as_deref().and_then(iwr_lan::normalize_mac_addr) {
            *self.mac = Some(mac);
        }
        let Some(primary) = peer.addrs.first() else { return };
        if recent && iwr_lan::is_unmatched_private_neighbor(self.addr, &peer.addrs) {
            self.addr.clone_from(primary);
        }
        let mut alts = self.alts.take().unwrap_or_default();
        alts.retain(|a| !iwr_lan::is_unmatched_private_neighbor(a, &peer.addrs));
        alts.extend_from_slice(&peer.addrs);
        *self.alts = normalize_alt_addrs(Some(alts), self.addr);
    }
}

// Re-evaluate overlap after every merge: a newly learned fingerprint must
// block conflicting records, even when an unpinned row bridged both NICs.
fn coalesce<T: SavedDevice>(rows: &mut Vec<T>) {
    for index in 0..rows.len() {
        if index >= rows.len() {
            break;
        }
        while let Some(offset) = {
            let (head, tail) = rows.split_at_mut(index + 1);
            let current = head[index].fields();
            tail.iter_mut().position(|r| current.matches(&r.fields()))
        } {
            let other = rows.remove(index + 1 + offset);
            rows[index].absorb(other);
        }
    }
}

fn generate_client_id_hex16() -> String {
    let mut bytes = [0u8; 8];
    OsRng.fill_bytes(&mut bytes);
    let mut out = String::with_capacity(16);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn is_valid_client_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= 64 && s.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
}

pub fn default_device_name() -> String {
    for var in ["COMPUTERNAME", "HOSTNAME"] {
        if let Ok(val) = std::env::var(var) {
            if let Some(clean) = sanitize_device_name(&val) {
                return clean;
            }
        }
    }
    "iwRemote-PC".to_string()
}

pub fn default_data_dir() -> PathBuf {
    if let Ok(override_dir) = std::env::var("IWR_DATA_DIR") {
        let trimmed = override_dir.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    #[cfg(target_os = "windows")]
    {
        if let Ok(appdata) = std::env::var("APPDATA") {
            if !appdata.trim().is_empty() {
                return PathBuf::from(appdata).join("iwRemote");
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(home) = std::env::var("HOME") {
            if !home.trim().is_empty() {
                return PathBuf::from(home)
                    .join("Library")
                    .join("Application Support")
                    .join("iwRemote");
            }
        }
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
            if !xdg.trim().is_empty() {
                return PathBuf::from(xdg).join("iwRemote");
            }
        }
        if let Ok(home) = std::env::var("HOME") {
            if !home.trim().is_empty() {
                return PathBuf::from(home).join(".config").join("iwRemote");
            }
        }
    }
    std::env::temp_dir().join("iwRemote")
}

pub fn default_download_dir(data_dir: &Path) -> PathBuf {
    if let Ok(override_dir) = std::env::var("IWR_DOWNLOAD_DIR") {
        let trimmed = override_dir.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    #[cfg(target_os = "windows")]
    {
        if let Ok(profile) = std::env::var("USERPROFILE") {
            if !profile.trim().is_empty() {
                return PathBuf::from(profile).join("Downloads").join("iwRemote");
            }
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        if let Ok(home) = std::env::var("HOME") {
            if !home.trim().is_empty() {
                return PathBuf::from(home).join("Downloads").join("iwRemote");
            }
        }
    }
    data_dir.join("downloads")
}

pub fn write_atomic_bytes(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write_atomic_bytes_inner(path, bytes, false)
}

fn sibling_suffixed_path(path: &Path, suffix: &str) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(suffix);
    PathBuf::from(os)
}

fn unix_epoch_ms_now() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
}

fn sync_parent_dir_best_effort(parent: &Path) {
    #[cfg(unix)]
    if let Err(err) = fs::File::open(parent).and_then(|d| d.sync_all()) {
        eprintln!(
            "[iwr-desktop] failed to sync parent directory {}: {err}",
            parent.display()
        );
    }
    #[cfg(not(unix))]
    let _ = parent;
}

fn write_bytes_to_temp(tmp_path: &Path, bytes: &[u8], restricted: bool) -> io::Result<()> {
    let write_res = (|| -> io::Result<()> {
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        if restricted {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        #[cfg(not(unix))]
        let _ = restricted;

        let mut file = opts.open(tmp_path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_file(tmp_path);
        return Err(err);
    }
    Ok(())
}

fn backup_existing_file_best_effort(path: &Path, parent: &Path, file_name: &str, restricted: bool) {
    let should_backup = fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() > 0);
    if !should_backup {
        return;
    }
    let existing = match fs::read(path) {
        Ok(bytes) if !bytes.is_empty() => bytes,
        Ok(_) => return,
        Err(err) => {
            eprintln!(
                "[iwr-desktop] skipping .bak copy for unreadable {}: {err}",
                path.display()
            );
            return;
        }
    };
    let bak_path = sibling_suffixed_path(path, ".bak");
    let seq = ATOMIC_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let bak_tmp = parent.join(format!(".{file_name}.{}.{seq}.bak.tmp", std::process::id()));
    if let Err(err) = write_bytes_to_temp(&bak_tmp, &existing, restricted) {
        eprintln!(
            "[iwr-desktop] failed writing backup {}: {err}",
            bak_path.display()
        );
        return;
    }
    if let Err(err) = fs::rename(&bak_tmp, &bak_path) {
        let _ = fs::remove_file(&bak_tmp);
        eprintln!(
            "[iwr-desktop] failed committing backup {}: {err}",
            bak_path.display()
        );
        return;
    }
    sync_parent_dir_best_effort(parent);
}

fn write_atomic_bytes_inner(path: &Path, bytes: &[u8], restricted: bool) -> io::Result<()> {
    write_atomic_bytes_with_options(path, bytes, restricted, true)
}

fn write_atomic_bytes_no_bak(path: &Path, bytes: &[u8], restricted: bool) -> io::Result<()> {
    write_atomic_bytes_with_options(path, bytes, restricted, false)
}

fn write_atomic_bytes_with_options(
    path: &Path,
    bytes: &[u8],
    restricted: bool,
    create_bak: bool,
) -> io::Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;

    let file_name = path
        .file_name()
        .map(|f| f.to_string_lossy().into_owned())
        .unwrap_or_else(|| "data.json".to_string());
    let seq = ATOMIC_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent.join(format!(".{file_name}.{}.{seq}.tmp", std::process::id()));

    write_bytes_to_temp(&tmp_path, bytes, restricted)?;

    if create_bak {
        backup_existing_file_best_effort(path, parent, &file_name, restricted);
    }

    if let Err(err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    sync_parent_dir_best_effort(parent);
    Ok(())
}

fn quarantine_corrupt_file(path: &Path, restricted: bool, reason: &str) -> io::Result<()> {
    let ts_ms = unix_epoch_ms_now();
    let candidate = sibling_suffixed_path(path, &format!(".corrupt.{ts_ms}"));
    let quarantine_path = if candidate.exists() {
        let seq = ATOMIC_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        sibling_suffixed_path(path, &format!(".corrupt.{ts_ms}.{seq}"))
    } else {
        candidate
    };

    match fs::rename(path, &quarantine_path) {
        Ok(()) => {
            if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
                sync_parent_dir_best_effort(parent);
            }
            eprintln!(
                "[iwr-desktop] quarantined corrupt {} to {} ({reason})",
                path.display(),
                quarantine_path.display()
            );
            Ok(())
        }
        Err(rename_err) => {
            fs::copy(path, &quarantine_path).map_err(|copy_err| {
                eprintln!(
                    "[iwr-desktop] failed to quarantine unreadable {} (rename: {rename_err}; copy: {copy_err})",
                    path.display()
                );
                copy_err
            })?;
            #[cfg(unix)]
            if restricted {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(&quarantine_path, fs::Permissions::from_mode(0o600));
            }
            #[cfg(not(unix))]
            let _ = restricted;
            eprintln!(
                "[iwr-desktop] quarantined corrupt {} via copy to {} ({reason}; rename failed: {rename_err})",
                path.display(),
                quarantine_path.display()
            );
            Ok(())
        }
    }
}

fn read_json_with_recovery<T: DeserializeOwned>(
    path: &Path,
    restricted: bool,
) -> io::Result<Option<T>> {
    let reason = match fs::read(path) {
        Ok(raw) => match serde_json::from_slice::<T>(&raw) {
            Ok(parsed) => return Ok(Some(parsed)),
            Err(err) => format!("JSON parse error: {err}"),
        },
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => format!("read error: {err}"),
    };

    let bak_path = sibling_suffixed_path(path, ".bak");
    match fs::read(&bak_path) {
        Ok(bak_raw) => match serde_json::from_slice::<T>(&bak_raw) {
            Ok(recovered) => {
                eprintln!(
                    "[iwr-desktop] recovered corrupted {} from backup ({reason})",
                    path.display()
                );
                write_atomic_bytes_no_bak(path, &bak_raw, restricted)?;
                return Ok(Some(recovered));
            }
            Err(bak_err) => {
                eprintln!(
                    "[iwr-desktop] backup {} also corrupt ({bak_err}); quarantining primary {}",
                    bak_path.display(),
                    path.display()
                );
            }
        },
        Err(bak_err) => {
            if bak_err.kind() != io::ErrorKind::NotFound {
                eprintln!(
                    "[iwr-desktop] backup {} unreadable ({bak_err}); quarantining primary {}",
                    bak_path.display(),
                    path.display()
                );
            }
        }
    }

    quarantine_corrupt_file(path, restricted, &reason)?;
    Ok(None)
}

fn write_atomic_json<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    let mut bytes = serde_json::to_vec_pretty(value)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    bytes.push(b'\n');
    write_atomic_bytes_inner(path, &bytes, false)
}

fn write_settings_disk_json(path: &Path, settings: &Settings) -> io::Result<()> {
    let mut disk_copy = settings.clone();
    disk_copy.relay_token = None;
    write_atomic_json(path, &disk_copy)
}

fn write_atomic_secrets_json<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    let mut bytes = serde_json::to_vec_pretty(value)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    bytes.push(b'\n');
    write_atomic_bytes_inner(path, &bytes, true)
}

struct StoreInner {
    settings: Settings,
    library: LibraryData,
    secrets: SecretsData,
    identity: IdentityKeypair,
}

pub struct DesktopStore {
    data_dir: PathBuf,
    settings_path: PathBuf,
    library_path: PathBuf,
    secrets_path: PathBuf,
    inner: Mutex<StoreInner>,
}

impl DesktopStore {
    pub fn open(data_dir: impl Into<PathBuf>) -> io::Result<Self> {
        let data_dir = data_dir.into();
        fs::create_dir_all(&data_dir)?;

        let settings_path = data_dir.join("settings.json");
        let library_path = data_dir.join("library.json");
        let secrets_path = data_dir.join("secrets.json");

        // 1. Load or initialize secrets.json
        let mut secrets_dirty = false;
        let (mut secrets, identity) = match read_json_with_recovery::<SecretsData>(&secrets_path, true)? {
            Some(mut loaded) => {
                let keypair = match decode_base64_fixed::<32>(&loaded.identity_secret_b64) {
                    Ok(secret) => IdentityKeypair::from_secret_bytes(secret),
                    Err(_) => {
                        secrets_dirty = true;
                        let fresh = IdentityKeypair::generate();
                        loaded.identity_secret_b64 = encode_base64(&fresh.secret_bytes());
                        fresh
                    }
                };
                if !is_valid_client_id(&loaded.client_id) {
                    secrets_dirty = true;
                    loaded.client_id = generate_client_id_hex16();
                }
                match load_unlock_key(&loaded) {
                    Some(mut existing_key) => {
                        #[cfg(windows)]
                        if loaded.unlock_key_dpapi_b64.is_none() || loaded.unlock_key_b64.is_some()
                        {
                            store_unlock_key(&mut loaded, &existing_key);
                            secrets_dirty = true;
                        }
                        zero_bytes_volatile(&mut existing_key);
                    }
                    None => {
                        secrets_dirty = true;
                        let mut raw_key = [0u8; 32];
                        OsRng.fill_bytes(&mut raw_key);
                        store_unlock_key(&mut loaded, &raw_key);
                        zero_bytes_volatile(&mut raw_key);
                    }
                }
                (loaded, keypair)
            }
            None => {
                secrets_dirty = true;
                let fresh = IdentityKeypair::generate();
                let mut raw_key = [0u8; 32];
                OsRng.fill_bytes(&mut raw_key);
                let mut data = SecretsData {
                    identity_secret_b64: encode_base64(&fresh.secret_bytes()),
                    client_id: generate_client_id_hex16(),
                    permanent_password: None,
                    relay_token: None,
                    saved_passwords: BTreeMap::new(),
                    unlock_key_b64: None,
                    #[cfg(windows)]
                    unlock_key_dpapi_b64: None,
                    saved_unlock_credentials: BTreeMap::new(),
                };
                store_unlock_key(&mut data, &raw_key);
                zero_bytes_volatile(&mut raw_key);
                (data, fresh)
            }
        };
        if secrets_dirty {
            write_atomic_secrets_json(&secrets_path, &secrets)?;
        }

        // 2. Load or initialize settings.json (keeping permanent_password_set synced)
        let mut settings_dirty = false;
        let mut settings = match read_json_with_recovery::<Settings>(&settings_path, false)? {
            Some(mut s) => {
                if s.listen_port < 1024 {
                    s.listen_port = DEFAULT_DIRECT_PORT;
                    settings_dirty = true;
                }
                if sanitize_device_name(&s.device_name).is_none() {
                    s.device_name = default_device_name();
                    settings_dirty = true;
                }
                if !s.saved_password_auth_migrated_v2 {
                    s.require_auth_for_saved_password = true;
                    s.saved_password_auth_migrated_v2 = true;
                    settings_dirty = true;
                }
                if !s.migrated_audio_default_v3 {
                    s.share_audio = true;
                    s.default_permissions.audio = true;
                    s.migrated_audio_default_v3 = true;
                    settings_dirty = true;
                }
                if !s.migrated_privacy_policy_v1 {
                    s.privacy_curtain_policy = if s.privacy_curtain {
                        PrivacyCurtainPolicy::Always
                    } else {
                        PrivacyCurtainPolicy::Auto
                    };
                    s.privacy_curtain = s.privacy_curtain_policy == PrivacyCurtainPolicy::Always;
                    s.migrated_privacy_policy_v1 = true;
                    settings_dirty = true;
                } else {
                    let mirrored = s.privacy_curtain_policy == PrivacyCurtainPolicy::Always;
                    if s.privacy_curtain != mirrored {
                        s.privacy_curtain = mirrored;
                        settings_dirty = true;
                    }
                }
                if !s.migrated_auto_lock_policy_v1 {
                    if s.auto_lock_on_disconnect == AutoLockPolicy::Always {
                        s.auto_lock_on_disconnect = AutoLockPolicy::Auto;
                    }
                    s.migrated_auto_lock_policy_v1 = true;
                    settings_dirty = true;
                }
                s
            }
            None => {
                settings_dirty = true;
                Settings::default()
            }
        };
        let has_perm = secrets.permanent_password.is_some();
        if settings.permanent_password_set != has_perm {
            settings.permanent_password_set = has_perm;
            settings_dirty = true;
        }
        if let Some(norm_url) = settings
            .relay_url
            .as_deref()
            .and_then(iwr_protocol::normalize_relay_base_url)
        {
            if settings.relay_url.as_deref() != Some(norm_url.as_str()) {
                settings.relay_url = Some(norm_url);
                settings_dirty = true;
            }
        } else if settings.relay_url.is_some() {
            settings.relay_url = None;
            settings_dirty = true;
        }
        if let Some(legacy_tok) = settings.relay_token.take() {
            let trimmed = legacy_tok.trim();
            if !trimmed.is_empty() && secrets.relay_token.is_none() {
                secrets.relay_token = Some(trimmed.to_string());
                write_atomic_secrets_json(&secrets_path, &secrets)?;
            }
            settings_dirty = true;
        }
        settings.relay_token = secrets.relay_token.clone();
        if settings_dirty {
            write_settings_disk_json(&settings_path, &settings)?;
        }

        // 3. Load or initialize library.json
        let library = match read_json_with_recovery::<LibraryData>(&library_path, false)? {
            Some(mut lib) => {
                for r in &mut lib.recents {
                    r.fields().normalize();
                }
                for b in &mut lib.address_book {
                    b.fields().normalize();
                }
                lib.recents.sort_by_key(|r| std::cmp::Reverse(r.last_connected));
                coalesce(&mut lib.recents);
                coalesce(&mut lib.address_book);
                lib
            },
            None => {
                let empty = LibraryData::default();
                write_atomic_json(&library_path, &empty)?;
                empty
            }
        };

        Ok(Self {
            data_dir,
            settings_path,
            library_path,
            secrets_path,
            inner: Mutex::new(StoreInner {
                settings,
                library,
                secrets,
                identity,
            }),
        })
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub fn identity_keypair(&self) -> IdentityKeypair {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.identity.clone()
    }

    pub fn client_id(&self) -> String {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.secrets.client_id.clone()
    }

    pub fn permanent_password(&self) -> Option<String> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.secrets.permanent_password.clone()
    }

    pub fn set_permanent_password(&self, password: Option<String>) -> io::Result<Settings> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let clean = password.filter(|p| !p.is_empty());
        let mut next_secrets = guard.secrets.clone();
        let mut next_settings = guard.settings.clone();
        next_secrets.permanent_password = clean;
        next_settings.permanent_password_set = next_secrets.permanent_password.is_some();
        write_atomic_secrets_json(&self.secrets_path, &next_secrets)?;
        if let Err(err) = write_settings_disk_json(&self.settings_path, &next_settings) {
            if let Err(rb_err) = write_atomic_secrets_json(&self.secrets_path, &guard.secrets) {
                eprintln!(
                    "[iwr-desktop] failed rolling back secrets.json after settings write error: {rb_err}"
                );
            }
            return Err(err);
        }
        guard.secrets = next_secrets;
        guard.settings = next_settings;
        Ok(guard.settings.clone())
    }

    pub fn get_settings(&self) -> Settings {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.settings.clone()
    }

    pub fn set_privacy_curtain_policy(&self, policy: PrivacyCurtainPolicy) -> io::Result<Settings> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut next_settings = guard.settings.clone();
        next_settings.privacy_curtain_policy = policy;
        next_settings.privacy_curtain = policy == PrivacyCurtainPolicy::Always;
        next_settings.migrated_privacy_policy_v1 = true;
        write_settings_disk_json(&self.settings_path, &next_settings)?;
        guard.settings = next_settings;
        Ok(guard.settings.clone())
    }

    pub fn set_privacy_curtain(&self, enabled: bool) -> io::Result<Settings> {
        let policy = if enabled {
            PrivacyCurtainPolicy::Always
        } else {
            PrivacyCurtainPolicy::Off
        };
        self.set_privacy_curtain_policy(policy)
    }

    pub fn update_settings(&self, patch: SettingsPatch) -> io::Result<SettingsUpdateOutcome> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ref am) = patch.accept_methods {
            let next_pw = am.password.unwrap_or(guard.settings.accept_methods.password);
            let next_ap = am.approve.unwrap_or(guard.settings.accept_methods.approve);
            if !next_pw && !next_ap {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "at least one accept method (password or approve) must remain enabled",
                ));
            }
        }
        let previous_port = guard.settings.listen_port;
        let previous_theme = guard.settings.theme;
        let mut next_settings = guard.settings.clone();

        if let Some(port) = patch.listen_port {
            if port >= 1024 {
                next_settings.listen_port = port;
            }
        }
        if let Some(lan) = patch.lan_discovery {
            next_settings.lan_discovery = lan;
        }
        if let Some(ref name) = patch.device_name {
            if let Some(clean) = sanitize_device_name(name) {
                next_settings.device_name = clean;
            }
        }
        if let Some(lang) = patch.language {
            next_settings.language = lang;
        }
        if let Some(theme) = patch.theme {
            next_settings.theme = theme;
        }
        if let Some(allow) = patch.allow_incoming {
            next_settings.allow_incoming = allow;
        }
        if let Some(am) = patch.accept_methods {
            if let Some(pw) = am.password {
                next_settings.accept_methods.password = pw;
            }
            if let Some(ap) = am.approve {
                next_settings.accept_methods.approve = ap;
            }
        }
        if let Some(policy) = patch.temp_password_policy {
            next_settings.temp_password_policy = policy;
        }
        if let Some(perms) = patch.default_permissions {
            if let Some(c) = perms.control {
                next_settings.default_permissions.control = c;
            }
            if let Some(cb) = perms.clipboard {
                next_settings.default_permissions.clipboard = cb;
            }
            if let Some(f) = perms.files {
                next_settings.default_permissions.files = f;
            }
            if let Some(a) = perms.audio {
                next_settings.default_permissions.audio = a;
            }
            if let Some(t) = perms.terminal {
                next_settings.default_permissions.terminal = t;
            }
        }
        if let Some(quality) = patch.quality {
            next_settings.quality = quality;
        }
        if let Some(auto_start) = patch.auto_start {
            next_settings.auto_start = auto_start;
        }
        if let Some(share_audio) = patch.share_audio {
            next_settings.share_audio = share_audio;
        }
        if let Some(clipboard_sync) = patch.clipboard_sync {
            next_settings.clipboard_sync = clipboard_sync;
        }
        if let Some(v) = patch.viewer {
            if let Some(sm) = v.scale_mode {
                next_settings.viewer.scale_mode = sm;
            }
            if let Some(ss) = v.show_stats {
                next_settings.viewer.show_stats = ss;
            }
            if let Some(tm) = v.touch_mode {
                next_settings.viewer.touch_mode = tm;
            }
            if let Some(kpm) = v.keyboard_popup_mode {
                next_settings.viewer.keyboard_popup_mode = kpm;
            }
            if let Some(sge) = v.shortcut_grab_enabled {
                next_settings.viewer.shortcut_grab_enabled = sge;
            }
        }
        if let Some(cb) = patch.close_behavior {
            next_settings.close_behavior = cb;
        }
        if let Some(policy) = patch.privacy_curtain_policy {
            next_settings.privacy_curtain_policy = policy;
            next_settings.privacy_curtain = policy == PrivacyCurtainPolicy::Always;
            next_settings.migrated_privacy_policy_v1 = true;
        }
        if let Some(policy) = patch.auto_lock_on_disconnect {
            next_settings.auto_lock_on_disconnect = policy;
            next_settings.migrated_auto_lock_policy_v1 = true;
        }
        if let Some(allow_unlock) = patch.allow_remote_unlock {
            next_settings.allow_remote_unlock = allow_unlock;
        }
        if let Some(req_auth) = patch.require_auth_for_saved_password {
            next_settings.require_auth_for_saved_password = req_auth;
        }
        if let Some(seen) = patch.vdd_guide_seen {
            next_settings.vdd_guide_seen = seen;
        }
        if let Some(dismissed) = patch.vdd_banner_dismissed {
            next_settings.vdd_banner_dismissed = dismissed;
        }
        if let Some(ref raw_relay_url) = patch.relay_url {
            let trimmed = raw_relay_url.trim();
            if trimmed.is_empty() {
                next_settings.relay_url = None;
            } else {
                let norm = iwr_protocol::normalize_relay_base_url(trimmed).ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "invalid relayUrl: must be ws:// or wss:// host[:port]",
                    )
                })?;
                next_settings.relay_url = Some(norm);
            }
        }
        let mut next_secrets_opt: Option<SecretsData> = None;
        if let Some(ref raw_relay_token) = patch.relay_token {
            let trimmed = raw_relay_token.trim();
            if trimmed.len() > 256 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "relayToken exceeds maximum length of 256 bytes",
                ));
            }
            let clean_tok = (!trimmed.is_empty()).then(|| trimmed.to_string());
            if clean_tok != guard.secrets.relay_token {
                let mut ns = guard.secrets.clone();
                ns.relay_token = clean_tok.clone();
                next_secrets_opt = Some(ns);
            }
            next_settings.relay_token = clean_tok;
        }

        next_settings.permanent_password_set = guard.secrets.permanent_password.is_some();
        if let Some(ref ns) = next_secrets_opt {
            write_atomic_secrets_json(&self.secrets_path, ns)?;
        }
        if let Err(err) = write_settings_disk_json(&self.settings_path, &next_settings) {
            if next_secrets_opt.is_some() {
                let _ = write_atomic_secrets_json(&self.secrets_path, &guard.secrets);
            }
            return Err(err);
        }
        if let Some(ns) = next_secrets_opt {
            guard.secrets = ns;
        }
        guard.settings = next_settings;

        let port_changed = guard.settings.listen_port != previous_port;
        let theme_changed = guard.settings.theme != previous_theme;
        Ok(SettingsUpdateOutcome {
            settings: guard.settings.clone(),
            port_changed,
            previous_port,
            theme_changed,
        })
    }

    pub fn has_saved_password(&self, key: &str) -> bool {
        let trimmed = key.trim();
        if trimmed.is_empty() {
            return false;
        }
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .secrets
            .saved_passwords
            .get(trimmed)
            .is_some_and(|s| !s.is_empty())
    }

    pub fn get_saved_password(&self, key: &str) -> Option<String> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.secrets.saved_passwords.get(key).cloned()
    }

    pub fn set_saved_password(&self, key: &str, password: Option<String>) -> io::Result<()> {
        let trimmed_key = key.trim();
        if trimmed_key.is_empty() {
            return Ok(());
        }
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut next_secrets = guard.secrets.clone();
        match password {
            Some(pw) if !pw.is_empty() => {
                next_secrets
                    .saved_passwords
                    .insert(trimmed_key.to_string(), pw);
            }
            _ => {
                next_secrets.saved_passwords.remove(trimmed_key);
            }
        }
        write_atomic_secrets_json(&self.secrets_path, &next_secrets)?;
        guard.secrets = next_secrets;
        Ok(())
    }

    pub fn get_saved_unlock_meta(&self, fingerprint: &str) -> (bool, bool) {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct UnlockMetaOnly {
            #[serde(default)]
            auto_unlock: bool,
        }

        let Some(norm_fp) = normalize_opt_fingerprint(Some(fingerprint)) else {
            return (false, false);
        };
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(mut pt) = decrypt_unlock_plaintext(&guard.secrets, &norm_fp) else {
            return (false, false);
        };
        let res = if let Ok(meta) = serde_json::from_slice::<UnlockMetaOnly>(&pt) {
            (true, meta.auto_unlock)
        } else if serde_json::from_slice::<serde::de::IgnoredAny>(&pt).is_ok() {
            (true, false)
        } else {
            (false, false)
        };
        zero_bytes_volatile(&mut pt);
        res
    }

    pub fn set_saved_unlock_auto(
        &self,
        fingerprint: &str,
        auto_unlock: bool,
    ) -> Result<bool, String> {
        let Some(norm_fp) = normalize_opt_fingerprint(Some(fingerprint)) else {
            return Ok(false);
        };
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(mut pt) = decrypt_unlock_plaintext(&guard.secrets, &norm_fp) else {
            return Ok(false);
        };
        let parsed = serde_json::from_slice::<serde_json::Value>(&pt);
        zero_bytes_volatile(&mut pt);
        let mut val = match parsed {
            Ok(v) => v,
            Err(_) => return Ok(false),
        };

        match val {
            serde_json::Value::Object(ref mut map) => {
                map.insert("autoUnlock".to_string(), serde_json::Value::Bool(auto_unlock));
            }
            serde_json::Value::String(ref mut pw) => {
                let cloned = pw.clone();
                // SAFETY: zeroing UTF-8 string bytes with NUL preserves UTF-8.
                zero_bytes_volatile(unsafe { pw.as_bytes_mut() });
                val = serde_json::json!({
                    "password": cloned,
                    "autoUnlock": auto_unlock,
                });
            }
            _ => return Ok(false),
        }

        let mut next_secrets = guard.secrets.clone();
        let mut key_bytes = load_unlock_key(&next_secrets).unwrap_or_else(|| {
            let mut fresh = [0u8; 32];
            OsRng.fill_bytes(&mut fresh);
            store_unlock_key(&mut next_secrets, &fresh);
            fresh
        });
        let mut nonce_bytes = [0u8; 12];
        OsRng.fill_bytes(&mut nonce_bytes);
        let mut new_pt = serde_json::to_vec(&val).map_err(|e| e.to_string())?;
        zero_value_strings(&mut val);
        let cipher = ChaCha20Poly1305::new(Key::from_slice(&key_bytes));
        zero_bytes_volatile(&mut key_bytes);
        let ct = cipher
            .encrypt(
                Nonce::from_slice(&nonce_bytes),
                Payload {
                    msg: &new_pt,
                    aad: norm_fp.as_bytes(),
                },
            )
            .map_err(|_| "unlock credential encryption failed".to_string())?;
        zero_bytes_volatile(&mut new_pt);

        next_secrets.saved_unlock_credentials.insert(
            norm_fp,
            EncryptedUnlockBlob {
                nonce_b64: encode_base64(&nonce_bytes),
                ciphertext_b64: encode_base64(&ct),
            },
        );
        write_atomic_secrets_json(&self.secrets_path, &next_secrets)
            .map_err(|e| e.to_string())?;
        guard.secrets = next_secrets;
        Ok(true)
    }

    pub fn get_saved_unlock_credential(&self, fingerprint: &str) -> Option<serde_json::Value> {
        let norm_fp = normalize_opt_fingerprint(Some(fingerprint))?;
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut pt = decrypt_unlock_plaintext(&guard.secrets, &norm_fp)?;
        let parsed = serde_json::from_slice::<serde_json::Value>(&pt).ok();
        zero_bytes_volatile(&mut pt);
        parsed
    }

    pub fn set_saved_unlock_credential(
        &self,
        fingerprint: &str,
        cred: Option<serde_json::Value>,
    ) -> io::Result<()> {
        let Some(norm_fp) = normalize_opt_fingerprint(Some(fingerprint)) else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid host fingerprint (expected 16..=64 hex characters)",
            ));
        };
        let is_empty = match &cred {
            None | Some(serde_json::Value::Null) => true,
            Some(serde_json::Value::String(s)) => s.is_empty(),
            Some(_) => false,
        };
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut next_secrets = guard.secrets.clone();
        if is_empty {
            next_secrets.saved_unlock_credentials.remove(&norm_fp);
            write_atomic_secrets_json(&self.secrets_path, &next_secrets)?;
            guard.secrets = next_secrets;
            return Ok(());
        }

        let mut key_bytes = load_unlock_key(&next_secrets).unwrap_or_else(|| {
            let mut fresh = [0u8; 32];
            OsRng.fill_bytes(&mut fresh);
            store_unlock_key(&mut next_secrets, &fresh);
            fresh
        });
        let mut nonce_bytes = [0u8; 12];
        OsRng.fill_bytes(&mut nonce_bytes);

        let mut pt = serde_json::to_vec(&cred)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        let cipher = ChaCha20Poly1305::new(Key::from_slice(&key_bytes));
        zero_bytes_volatile(&mut key_bytes);
        let ct = cipher
            .encrypt(
                Nonce::from_slice(&nonce_bytes),
                Payload {
                    msg: &pt,
                    aad: norm_fp.as_bytes(),
                },
            )
            .map_err(|_| io::Error::other("unlock credential encryption failed"))?;
        zero_bytes_volatile(&mut pt);

        next_secrets.saved_unlock_credentials.insert(
            norm_fp,
            EncryptedUnlockBlob {
                nonce_b64: encode_base64(&nonce_bytes),
                ciphertext_b64: encode_base64(&ct),
            },
        );
        write_atomic_secrets_json(&self.secrets_path, &next_secrets)?;
        guard.secrets = next_secrets;
        Ok(())
    }

    pub fn list_recents(&self) -> Vec<RecentEntry> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut list = guard.library.recents.clone();
        list.sort_by_key(|a| std::cmp::Reverse(a.last_connected));
        list
    }

    pub fn add_recent(&self, mut entry: RecentEntry) -> io::Result<()> {
        if entry.addr.trim().is_empty() {
            return Ok(());
        }
        entry.fields().normalize();
        entry.name = sanitize_device_name(&entry.name).unwrap_or_else(|| entry.addr.clone());
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut next_library = guard.library.clone();
        next_library.recents.insert(0, entry);
        coalesce(&mut next_library.recents);
        let recent = &mut next_library.recents[0];
        if recent.mac.is_none() && recent.fingerprint.is_some() {
            recent.mac = next_library.address_book.iter()
                .find(|b| b.fingerprint == recent.fingerprint)
                .and_then(|b| b.mac.clone());
        }
        next_library
            .recents
            .sort_by_key(|a| std::cmp::Reverse(a.last_connected));
        if next_library.recents.len() > MAX_RECENTS {
            next_library.recents.truncate(MAX_RECENTS);
        }
        write_atomic_json(&self.library_path, &next_library)?;
        guard.library = next_library;
        Ok(())
    }

    pub fn remove_recent(&self, addr_or_fp: &str) -> io::Result<()> {
        let target = addr_or_fp.trim();
        if target.is_empty() {
            return Ok(());
        }
        let norm_target = normalize_host_addr(target, DEFAULT_DIRECT_PORT);
        let lower_target = target.to_ascii_lowercase();

        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut next_library = guard.library.clone();
        next_library.recents.retain(|r| {
            let matches_raw = r.addr == target;
            let matches_norm = norm_target.as_deref().is_some_and(|n| r.addr == n);
            let matches_fp = r
                .fingerprint
                .as_deref()
                .is_some_and(|fp| fp.eq_ignore_ascii_case(&lower_target));
            !matches_raw && !matches_norm && !matches_fp
        });
        write_atomic_json(&self.library_path, &next_library)?;
        guard.library = next_library;
        Ok(())
    }

    pub fn list_address_book(&self) -> Vec<AddressBookEntry> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.library.address_book.clone()
    }

    pub fn upsert_address_book(&self, mut entry: AddressBookEntry) -> io::Result<()> {
        entry.id = entry.id.trim().to_string();
        entry.alias = entry.alias.trim().to_string();
        if entry.id.is_empty() || entry.addr.trim().is_empty() {
            return Ok(());
        }
        entry.fields().normalize();
        entry.note = entry
            .note
            .map(|n| n.trim().to_string())
            .filter(|n| !n.is_empty());
        let edited_mac = entry.mac.clone();
        let edited_note = entry.note.clone();
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut next_library = guard.library.clone();
        let book = &mut next_library.address_book;
        let by_id = book.iter().position(|b| b.id == entry.id);
        let index = by_id.or_else(|| {
            book.iter().position(|b| entry.fingerprint.is_some() && entry.fingerprint == b.fingerprint)
        }).or_else(|| book.iter_mut().position(|b| entry.fields().matches(&b.fields())));
        if let Some(i) = index {
            let mut existing = book.remove(i);
            if by_id.is_none() {
                entry.id.clone_from(&existing.id);
                if !existing.alias.is_empty() {
                    entry.alias.clone_from(&existing.alias);
                }
                entry.note = existing.note.take().or(entry.note);
            }
            if entry.fields().matches(&existing.fields()) {
                entry.absorb(existing);
            }
        }
        if entry.alias.is_empty() {
            return Ok(());
        }
        book.insert(0, entry);
        coalesce(book);
        let mut merged = book.remove(0);
        if by_id.is_some() {
            merged.mac = edited_mac;
            merged.note = edited_note;
        }
        book.insert(index.unwrap_or(book.len()).min(book.len()), merged);
        write_atomic_json(&self.library_path, &next_library)?;
        guard.library = next_library;
        Ok(())
    }

    pub fn remove_address_book(&self, id: &str) -> io::Result<()> {
        let target = id.trim();
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut next_library = guard.library.clone();
        next_library.address_book.retain(|b| b.id != target);
        write_atomic_json(&self.library_path, &next_library)?;
        guard.library = next_library;
        Ok(())
    }

    pub fn merge_discovered_peers(
        &self,
        peers: &[iwr_lan::LanPeer],
    ) -> io::Result<(bool, bool)> {
        let by_fp: BTreeMap<_, _> = peers.iter().filter_map(|p| {
            normalize_opt_fingerprint(Some(&p.fingerprint)).map(|fp| (fp, p))
        }).collect();
        if by_fp.is_empty() {
            return Ok((false, false));
        }
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut next_library = guard.library.clone();
        for recent in &mut next_library.recents {
            if let Some(peer) = recent.fingerprint.as_ref().and_then(|fp| by_fp.get(fp)) {
                recent.fields().sync(peer, true);
            }
        }
        for entry in &mut next_library.address_book {
            if let Some(peer) = entry.fingerprint.as_ref().and_then(|fp| by_fp.get(fp)) {
                entry.fields().sync(peer, false);
            }
        }
        let recents_changed = next_library.recents != guard.library.recents;
        let book_changed = next_library.address_book != guard.library.address_book;
        if recents_changed || book_changed {
            coalesce(&mut next_library.recents);
            coalesce(&mut next_library.address_book);
            write_atomic_json(&self.library_path, &next_library)?;
            guard.library = next_library;
        }
        Ok((recents_changed, book_changed))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(1);

    fn temp_test_dir(tag: &str) -> PathBuf {
        let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "iwr-desktop-store-test-{tag}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn settings_library_and_secrets_round_trip_atomically() {
        let dir = temp_test_dir("roundtrip");
        let store1 = DesktopStore::open(&dir).expect("open store1");
        let fp1 = store1.identity_keypair().fingerprint();
        let cid1 = store1.client_id();
        assert_eq!(fp1.len(), 16);
        assert_eq!(cid1.len(), 16);
        assert!(cid1.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_eq!(ThemeSetting::default(), ThemeSetting::Light);
        assert_eq!(store1.get_settings().theme, ThemeSetting::Light);

        let updated = store1
            .update_settings(SettingsPatch {
                device_name: Some("Studio-Rig".to_string()),
                language: Some(Language::En),
                theme: Some(ThemeSetting::Dark),
                lan_discovery: Some(false),
                accept_methods: Some(AcceptMethodsPatch {
                    password: Some(true),
                    approve: Some(false),
                }),
                default_permissions: Some(PermissionsPatch {
                    control: Some(true),
                    clipboard: Some(true),
                    files: Some(false),
                    audio: None,
                    terminal: Some(false),
                }),
                ..Default::default()
            })
            .expect("update settings");
        assert_eq!(updated.settings.device_name, "Studio-Rig");
        assert_eq!(updated.settings.language, Language::En);
        assert!(!updated.settings.lan_discovery);
        assert!(!updated.settings.accept_methods.approve);
        assert!(!updated.settings.default_permissions.files);
        assert!(!updated.settings.default_permissions.terminal);

        store1
            .add_recent(RecentEntry {
                addr: "192.168.1.50".to_string(),
                alt_addrs: Some(vec!["100.64.0.8:21120".to_string()]),
                fingerprint: Some("A1B2C3D4E5F60718".to_string()),
                mac: Some("aa-bb-cc-dd-ee-ff".to_string()),
                name: "Work-PC".to_string(),
                platform: Platform::Windows,
                last_connected: 1_700_000_001_000,
            })
            .expect("add recent 1");
        store1
            .add_recent(RecentEntry {
                addr: "192.168.1.99:21120".to_string(),
                alt_addrs: None,
                fingerprint: Some("a1b2c3d4e5f60718".to_string()),
                mac: None,
                name: "Work-PC Updated".to_string(),
                platform: Platform::Windows,
                last_connected: 1_700_000_005_000,
            })
            .expect("add recent dedup by fingerprint");

        store1
            .upsert_address_book(AddressBookEntry {
                id: "entry-1".to_string(),
                addr: "10.0.0.12".to_string(),
                alt_addrs: None,
                fingerprint: Some("1122334455667788".to_string()),
                mac: None,
                alias: "Home NAS".to_string(),
                platform: Some(Platform::Linux),
                note: Some("Tailscale".to_string()),
            })
            .expect("upsert address book");

        // Ensure no leftover .tmp files exist after atomic writes
        let entries: Vec<String> = fs::read_dir(&dir)
            .expect("read_dir")
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert!(entries.contains(&"settings.json".to_string()));
        assert!(entries.contains(&"library.json".to_string()));
        assert!(entries.contains(&"secrets.json".to_string()));
        assert!(!entries.iter().any(|n| n.ends_with(".tmp")));

        // Reopen from disk and verify full persistence
        let store2 = DesktopStore::open(&dir).expect("reopen store2");
        assert_eq!(store2.identity_keypair().fingerprint(), fp1);
        assert_eq!(store2.client_id(), cid1);
        assert_eq!(store2.get_settings(), updated.settings);

        let recents = store2.list_recents();
        assert_eq!(recents.len(), 1);
        assert_eq!(recents[0].addr, "192.168.1.99:21120");
        assert_eq!(recents[0].name, "Work-PC Updated");
        assert_eq!(recents[0].mac.as_deref(), Some("AA:BB:CC:DD:EE:FF"));

        store2
            .remove_recent("a1b2c3d4e5f60718")
            .expect("remove recent by fp");
        assert!(store2.list_recents().is_empty());

        let book = store2.list_address_book();
        assert_eq!(book.len(), 1);
        assert_eq!(book[0].addr, "10.0.0.12:21120");
        assert_eq!(book[0].alias, "Home NAS");

        store2
            .remove_address_book("entry-1")
            .expect("remove address book");
        assert!(store2.list_address_book().is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn saved_passwords_and_permanent_password_sync_settings() {
        let dir = temp_test_dir("secrets");
        let store = DesktopStore::open(&dir).expect("open store");
        assert!(!store.get_settings().permanent_password_set);
        assert_eq!(store.get_saved_password("peer-1"), None);

        store
            .set_saved_password("peer-1", Some("pw-alpha".to_string()))
            .expect("save pw");
        assert_eq!(
            store.get_saved_password("peer-1").as_deref(),
            Some("pw-alpha")
        );

        let s1 = store
            .set_permanent_password(Some("perm-secret".to_string()))
            .expect("set permanent pw");
        assert!(s1.permanent_password_set);

        let reopened = DesktopStore::open(&dir).expect("reopen");
        assert_eq!(
            reopened.permanent_password().as_deref(),
            Some("perm-secret")
        );
        assert!(reopened.get_settings().permanent_password_set);
        assert_eq!(
            reopened.get_saved_password("peer-1").as_deref(),
            Some("pw-alpha")
        );

        reopened
            .set_saved_password("peer-1", None)
            .expect("clear saved pw");
        assert_eq!(reopened.get_saved_password("peer-1"), None);

        let s2 = reopened
            .set_permanent_password(None)
            .expect("clear permanent pw");
        assert!(!s2.permanent_password_set);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn port_change_reconfiguration_validation() {
        let dir = temp_test_dir("port");
        let store = DesktopStore::open(&dir).expect("open store");
        assert_eq!(store.get_settings().listen_port, 21120);

        let outcome = store
            .update_settings(SettingsPatch {
                listen_port: Some(21128),
                ..Default::default()
            })
            .expect("update valid port");
        assert!(outcome.port_changed);
        assert_eq!(outcome.previous_port, 21120);
        assert_eq!(outcome.settings.listen_port, 21128);

        // Invalid privileged port (< 1024) preserves previous port
        let unchanged = store
            .update_settings(SettingsPatch {
                listen_port: Some(80),
                ..Default::default()
            })
            .expect("ignore invalid port");
        assert!(!unchanged.port_changed);
        assert_eq!(unchanged.settings.listen_port, 21128);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn touch_mode_inertial_accepts_legacy_snug_alias() {
        assert_eq!(
            serde_json::from_str::<TouchMode>("\"inertial\"").unwrap(),
            TouchMode::Inertial
        );
        assert_eq!(
            serde_json::from_str::<TouchMode>("\"snug\"").unwrap(),
            TouchMode::Inertial
        );
        assert_eq!(
            serde_json::to_string(&TouchMode::Inertial).unwrap(),
            "\"inertial\""
        );
    }

    #[test]
    fn close_behavior_round_trips_and_falls_back_to_ask_on_unknown_strings() {
        for (variant, wire) in [
            (CloseBehavior::Ask, "\"ask\""),
            (CloseBehavior::Minimize, "\"minimize\""),
            (CloseBehavior::Quit, "\"quit\""),
        ] {
            assert_eq!(serde_json::to_string(&variant).unwrap(), wire);
            assert_eq!(serde_json::from_str::<CloseBehavior>(wire).unwrap(), variant);
        }

        assert_eq!(CloseBehavior::default(), CloseBehavior::Ask);
        for unknown in ["\"prompt\"", "\"tray\"", "\"\"", "\"ASK\""] {
            assert_eq!(
                serde_json::from_str::<CloseBehavior>(unknown).unwrap(),
                CloseBehavior::Ask
            );
        }
    }

    #[test]
    fn legacy_settings_json_without_close_behavior_defaults_to_ask_and_preserves_fields() {
        let dir = temp_test_dir("legacy-close-behavior");
        fs::create_dir_all(&dir).expect("create test dir");
        let legacy_json = r#"{
  "listenPort": 21155,
  "lanDiscovery": false,
  "deviceName": "Legacy-Workstation",
  "language": "en",
  "theme": "dark",
  "allowIncoming": false,
  "acceptMethods": { "password": true, "approve": false },
  "tempPasswordPolicy": "manual",
  "permanentPasswordSet": false,
  "defaultPermissions": { "control": true, "clipboard": false, "files": false, "audio": false },
  "quality": { "preset": "hd", "bitrateKbps": 8000, "fps": 60, "codec": "auto" },
  "autoStart": true,
  "shareAudio": true,
  "clipboardSync": false,
  "viewer": { "scaleMode": "original", "showStats": true, "touchMode": "touch" }
}"#;
        let direct: Settings =
            serde_json::from_str(legacy_json).expect("deserialize legacy settings JSON");
        assert_eq!(direct.close_behavior, CloseBehavior::Ask);
        assert!(direct.default_permissions.terminal);

        fs::write(dir.join("settings.json"), legacy_json).expect("write legacy settings.json");

        let store = DesktopStore::open(&dir).expect("open store with legacy settings.json");
        let loaded = store.get_settings();
        assert_eq!(loaded.close_behavior, CloseBehavior::Ask);
        assert_eq!(loaded.listen_port, 21155);
        assert!(!loaded.lan_discovery);
        assert_eq!(loaded.device_name, "Legacy-Workstation");
        assert_eq!(loaded.language, Language::En);
        assert_eq!(loaded.theme, ThemeSetting::Dark);
        assert!(!loaded.allow_incoming);
        assert!(!loaded.accept_methods.approve);
        assert_eq!(loaded.temp_password_policy, TempPasswordPolicy::Manual);
        assert_eq!(loaded.quality.preset, QualityPreset::Hd);
        assert!(loaded.auto_start);
        assert!(loaded.share_audio);
        assert!(!loaded.clipboard_sync);
        assert_eq!(loaded.viewer.scale_mode, ScaleMode::Original);
        assert!(loaded.viewer.show_stats);
        assert_eq!(loaded.viewer.touch_mode, TouchMode::Touch);
        assert_eq!(loaded.viewer.keyboard_popup_mode, KeyboardPopupMode::Auto);

        let patched = store
            .update_settings(SettingsPatch {
                viewer: Some(ViewerSettingsPatch {
                    keyboard_popup_mode: Some(KeyboardPopupMode::Pill),
                    ..Default::default()
                }),
                ..Default::default()
            })
            .expect("update keyboard_popup_mode");
        assert_eq!(
            patched.settings.viewer.keyboard_popup_mode,
            KeyboardPopupMode::Pill
        );
        let serialized_viewer = serde_json::to_value(patched.settings.viewer).unwrap();
        assert_eq!(serialized_viewer["keyboardPopupMode"], "pill");
        drop(store);

        let reopened = DesktopStore::open(&dir).expect("reopen with keyboard_popup_mode");
        assert_eq!(
            reopened.get_settings().viewer.keyboard_popup_mode,
            KeyboardPopupMode::Pill
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn update_settings_persists_close_behavior_across_reopen() {
        let dir = temp_test_dir("persist-close-behavior");
        let store = DesktopStore::open(&dir).expect("open store");
        assert_eq!(store.get_settings().close_behavior, CloseBehavior::Ask);

        let min_out = store
            .update_settings(SettingsPatch {
                close_behavior: Some(CloseBehavior::Minimize),
                ..Default::default()
            })
            .expect("update close_behavior to minimize");
        assert_eq!(min_out.settings.close_behavior, CloseBehavior::Minimize);

        // Unrelated patch with close_behavior: None must keep Minimize intact
        let keep_out = store
            .update_settings(SettingsPatch {
                device_name: Some("Keep-Minimize".to_string()),
                ..Default::default()
            })
            .expect("update device_name only");
        assert_eq!(keep_out.settings.close_behavior, CloseBehavior::Minimize);

        let reopened = DesktopStore::open(&dir).expect("reopen store");
        assert_eq!(reopened.get_settings().close_behavior, CloseBehavior::Minimize);
        assert_eq!(reopened.get_settings().device_name, "Keep-Minimize");

        let quit_out = reopened
            .update_settings(SettingsPatch {
                close_behavior: Some(CloseBehavior::Quit),
                ..Default::default()
            })
            .expect("update close_behavior to quit");
        assert_eq!(quit_out.settings.close_behavior, CloseBehavior::Quit);

        let reopened2 = DesktopStore::open(&dir).expect("reopen store2");
        assert_eq!(reopened2.get_settings().close_behavior, CloseBehavior::Quit);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn unlock_settings_defaults_and_encrypted_unlock_credentials_round_trip() {
        let dir = temp_test_dir("unlock-secrets");
        let store = DesktopStore::open(&dir).expect("open store");

        let s = store.get_settings();
        assert_eq!(s.privacy_curtain_policy, PrivacyCurtainPolicy::Auto);
        assert!(!s.privacy_curtain);
        assert_eq!(s.auto_lock_on_disconnect, AutoLockPolicy::Auto);
        assert!(s.allow_remote_unlock);

        let upd = store
            .update_settings(SettingsPatch {
                auto_lock_on_disconnect: Some(AutoLockPolicy::IfWasLocked),
                allow_remote_unlock: Some(false),
                ..Default::default()
            })
            .expect("update unlock settings");
        assert_eq!(upd.settings.auto_lock_on_disconnect, AutoLockPolicy::IfWasLocked);
        assert!(!upd.settings.allow_remote_unlock);

        // Invalid non-16-hex fingerprint must be rejected.
        assert!(store
            .set_saved_unlock_credential("192.168.1.10:21120", Some(serde_json::json!("pw")))
            .is_err());

        // Encrypt & store credential under normalized 16-hex fingerprint.
        let cred = serde_json::json!({ "password": "MyOsPassword!42" });
        store
            .set_saved_unlock_credential("A1B2C3D4E5F60718", Some(cred.clone()))
            .expect("save encrypted unlock credential");

        // Plaintext password must NEVER appear in secrets.json on disk.
        let raw_secrets = fs::read_to_string(dir.join("secrets.json")).expect("read secrets.json");
        assert!(!raw_secrets.contains("MyOsPassword!42"));

        let reopened = DesktopStore::open(&dir).expect("reopen store");
        assert_eq!(
            reopened.get_settings().auto_lock_on_disconnect,
            AutoLockPolicy::IfWasLocked
        );
        assert!(!reopened.get_settings().allow_remote_unlock);
        assert_eq!(
            reopened.get_saved_unlock_credential("a1b2c3d4e5f60718"),
            Some(cred)
        );

        reopened
            .set_saved_unlock_credential("a1b2c3d4e5f60718", Some(serde_json::Value::Null))
            .expect("delete unlock credential");
        assert_eq!(
            reopened.get_saved_unlock_credential("a1b2c3d4e5f60718"),
            None
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn saved_password_meta_unlock_auto_require_auth_setting_and_64_hex_fp() {
        let dir = temp_test_dir("unlock-meta-and-64hex");
        let store = DesktopStore::open(&dir).expect("open store");

        // Default require_auth_for_saved_password is true and round-trips through update/reopen.
        assert!(store.get_settings().require_auth_for_saved_password);
        assert!(store.get_settings().saved_password_auth_migrated_v2);
        let upd_off = store
            .update_settings(SettingsPatch {
                require_auth_for_saved_password: Some(false),
                ..Default::default()
            })
            .expect("disable require_auth_for_saved_password");
        assert!(!upd_off.settings.require_auth_for_saved_password);
        let upd = store
            .update_settings(SettingsPatch {
                require_auth_for_saved_password: Some(true),
                ..Default::default()
            })
            .expect("enable require_auth_for_saved_password");
        assert!(upd.settings.require_auth_for_saved_password);

        // has_saved_password checks trimmed non-empty entries.
        assert!(!store.has_saved_password("peer-z"));
        assert!(!store.has_saved_password("   "));
        store
            .set_saved_password("peer-z", Some("pw-z".to_string()))
            .expect("save pw-z");
        assert!(store.has_saved_password("peer-z"));
        assert!(store.has_saved_password(" peer-z "));
        store
            .set_saved_password("peer-z", None)
            .expect("clear pw-z");
        assert!(!store.has_saved_password("peer-z"));

        // 64-hex uppercase fingerprint normalizes to lowercase and works across unlock APIs.
        let fp64_upper = "A1B2C3D4E5F60718A1B2C3D4E5F60718A1B2C3D4E5F60718A1B2C3D4E5F60718";
        let fp64_lower = fp64_upper.to_ascii_lowercase();
        assert_eq!(store.get_saved_unlock_meta(fp64_upper), (false, false));
        assert!(!store
            .set_saved_unlock_auto(fp64_upper, true)
            .expect("set_saved_unlock_auto missing"));

        store
            .set_saved_unlock_credential(
                fp64_upper,
                Some(serde_json::json!({ "password": "OS-Secret-64", "autoUnlock": false })),
            )
            .expect("save 64-hex unlock credential");
        assert_eq!(store.get_saved_unlock_meta(&fp64_lower), (true, false));

        assert!(store
            .set_saved_unlock_auto(fp64_upper, true)
            .expect("enable autoUnlock"));
        assert_eq!(store.get_saved_unlock_meta(&fp64_lower), (true, true));
        assert_eq!(
            store.get_saved_unlock_credential(&fp64_lower),
            Some(serde_json::json!({ "password": "OS-Secret-64", "autoUnlock": true }))
        );

        let reopened = DesktopStore::open(&dir).expect("reopen");
        assert!(reopened.get_settings().require_auth_for_saved_password);
        assert_eq!(reopened.get_saved_unlock_meta(&fp64_lower), (true, true));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn saved_password_auth_defaults_true_and_migrates_legacy_false_once_v2() {
        // 1. Fresh store defaults require_auth_for_saved_password to true and starts migrated.
        let fresh_dir = temp_test_dir("saved-pw-auth-fresh");
        let fresh_store = DesktopStore::open(&fresh_dir).expect("open fresh store");
        let fresh_settings = fresh_store.get_settings();
        assert!(fresh_settings.require_auth_for_saved_password);
        assert!(fresh_settings.saved_password_auth_migrated_v2);
        let _ = fs::remove_dir_all(&fresh_dir);

        // 2. Legacy settings.json with requireAuthForSavedPassword=false (and no savedPasswordAuthMigratedV2)
        //    is upgraded once to true on load, persisted, and respects subsequent user opt-out to false.
        let legacy_dir = temp_test_dir("saved-pw-auth-v2-migrate");
        fs::create_dir_all(&legacy_dir).expect("create legacy test dir");
        let legacy_json = serde_json::json!({
            "listenPort": 21120,
            "lanDiscovery": true,
            "deviceName": "Legacy-User-Mac",
            "language": "en",
            "theme": "light",
            "allowIncoming": true,
            "acceptMethods": { "password": true, "approve": true },
            "tempPasswordPolicy": "afterSession",
            "permanentPasswordSet": false,
            "defaultPermissions": { "control": true, "clipboard": true, "files": true, "audio": false, "terminal": true },
            "quality": { "preset": "balanced", "bitrateKbps": null, "fps": null, "codec": "auto" },
            "autoStart": false,
            "shareAudio": false,
            "clipboardSync": true,
            "viewer": { "scaleMode": "fit", "showStats": false, "touchMode": "touchpad" },
            "requireAuthForSavedPassword": false
        });
        fs::write(
            legacy_dir.join("settings.json"),
            serde_json::to_vec_pretty(&legacy_json).unwrap(),
        )
        .expect("write legacy settings.json");

        let migrated_store = DesktopStore::open(&legacy_dir).expect("open legacy store");
        let migrated = migrated_store.get_settings();
        assert!(migrated.require_auth_for_saved_password);
        assert!(migrated.saved_password_auth_migrated_v2);

        // Verify persisted on disk.
        let disk_raw: serde_json::Value = serde_json::from_slice(
            &fs::read(legacy_dir.join("settings.json")).expect("read migrated settings.json"),
        )
        .expect("parse migrated settings.json");
        assert_eq!(disk_raw["requireAuthForSavedPassword"], serde_json::json!(true));
        assert_eq!(disk_raw["savedPasswordAuthMigratedV2"], serde_json::json!(true));

        // User explicitly toggles it back to false -> reloading must keep false!
        let opted_out = migrated_store
            .update_settings(SettingsPatch {
                require_auth_for_saved_password: Some(false),
                ..Default::default()
            })
            .expect("opt out of requireAuthForSavedPassword");
        assert!(!opted_out.settings.require_auth_for_saved_password);
        assert!(opted_out.settings.saved_password_auth_migrated_v2);
        drop(migrated_store);

        let reopened = DesktopStore::open(&legacy_dir).expect("reopen after opt-out");
        assert!(!reopened.get_settings().require_auth_for_saved_password);
        assert!(reopened.get_settings().saved_password_auth_migrated_v2);

        let _ = fs::remove_dir_all(&legacy_dir);
    }

    #[test]
    fn audio_default_migrates_once_v3_and_respects_user_opt_out() {
        let fresh_dir = temp_test_dir("audio-default-fresh");
        let fresh_store = DesktopStore::open(&fresh_dir).expect("open fresh store");
        let fresh = fresh_store.get_settings();
        assert!(fresh.share_audio);
        assert!(fresh.default_permissions.audio);
        assert!(fresh.migrated_audio_default_v3);
        let _ = fs::remove_dir_all(&fresh_dir);

        let legacy_dir = temp_test_dir("audio-v3-migrate");
        fs::create_dir_all(&legacy_dir).expect("create legacy test dir");
        let legacy_json = serde_json::json!({
            "listenPort": 21120,
            "lanDiscovery": true,
            "deviceName": "Legacy-Audio-Host",
            "language": "en",
            "theme": "light",
            "allowIncoming": true,
            "acceptMethods": { "password": true, "approve": true },
            "tempPasswordPolicy": "afterSession",
            "permanentPasswordSet": false,
            "defaultPermissions": { "control": true, "clipboard": true, "files": true, "audio": false, "terminal": true },
            "quality": { "preset": "balanced", "bitrateKbps": null, "fps": null, "codec": "auto" },
            "autoStart": false,
            "shareAudio": false,
            "clipboardSync": true,
            "viewer": { "scaleMode": "fit", "showStats": false, "touchMode": "touchpad" },
            "savedPasswordAuthMigratedV2": true
        });
        fs::write(
            legacy_dir.join("settings.json"),
            serde_json::to_vec_pretty(&legacy_json).unwrap(),
        )
        .expect("write legacy settings.json");

        let migrated_store = DesktopStore::open(&legacy_dir).expect("open legacy store");
        let migrated = migrated_store.get_settings();
        assert!(migrated.share_audio);
        assert!(migrated.default_permissions.audio);
        assert!(migrated.migrated_audio_default_v3);

        let disk_raw: serde_json::Value = serde_json::from_slice(
            &fs::read(legacy_dir.join("settings.json")).expect("read migrated settings.json"),
        )
        .expect("parse migrated settings.json");
        assert_eq!(disk_raw["shareAudio"], serde_json::json!(true));
        assert_eq!(
            disk_raw["defaultPermissions"]["audio"],
            serde_json::json!(true)
        );
        assert_eq!(disk_raw["migratedAudioDefaultV3"], serde_json::json!(true));

        let opted_out = migrated_store
            .update_settings(SettingsPatch {
                share_audio: Some(false),
                default_permissions: Some(PermissionsPatch {
                    audio: Some(false),
                    ..Default::default()
                }),
                ..Default::default()
            })
            .expect("opt out of share_audio");
        assert!(!opted_out.settings.share_audio);
        assert!(!opted_out.settings.default_permissions.audio);
        assert!(opted_out.settings.migrated_audio_default_v3);
        drop(migrated_store);

        let reopened = DesktopStore::open(&legacy_dir).expect("reopen after audio opt-out");
        assert!(!reopened.get_settings().share_audio);
        assert!(!reopened.get_settings().default_permissions.audio);
        assert!(reopened.get_settings().migrated_audio_default_v3);

        let _ = fs::remove_dir_all(&legacy_dir);
    }

    #[test]
    fn privacy_curtain_and_auto_lock_policies_migrate_v1_and_preserve_explicit_choices() {
        // 1. Fresh store defaults to PrivacyCurtainPolicy::Auto + AutoLockPolicy::Auto + migrated flags true.
        let fresh_dir = temp_test_dir("policy-v1-fresh");
        let fresh_store = DesktopStore::open(&fresh_dir).expect("open fresh store");
        let fresh = fresh_store.get_settings();
        assert_eq!(fresh.privacy_curtain_policy, PrivacyCurtainPolicy::Auto);
        assert!(!fresh.privacy_curtain);
        assert!(fresh.migrated_privacy_policy_v1);
        assert_eq!(fresh.auto_lock_on_disconnect, AutoLockPolicy::Auto);
        assert!(fresh.migrated_auto_lock_policy_v1);
        let _ = fs::remove_dir_all(&fresh_dir);

        // 2. Legacy settings.json with privacyCurtain: true and autoLockOnDisconnect: "always"
        //    migrates to PrivacyCurtainPolicy::Always + AutoLockPolicy::Auto.
        let legacy_true_dir = temp_test_dir("policy-v1-legacy-true");
        fs::create_dir_all(&legacy_true_dir).expect("create legacy_true_dir");
        let legacy_true = serde_json::json!({
            "listenPort": 21120,
            "lanDiscovery": true,
            "deviceName": "Legacy-True",
            "language": "en",
            "theme": "light",
            "allowIncoming": true,
            "acceptMethods": { "password": true, "approve": true },
            "tempPasswordPolicy": "after-session",
            "permanentPasswordSet": false,
            "defaultPermissions": { "control": true, "clipboard": true, "files": true, "audio": true, "terminal": true },
            "quality": { "preset": "balanced", "bitrateKbps": null, "fps": null, "codec": "auto" },
            "autoStart": false,
            "shareAudio": true,
            "clipboardSync": true,
            "viewer": { "scaleMode": "fit", "showStats": false, "touchMode": "touchpad" },
            "privacyCurtain": true,
            "autoLockOnDisconnect": "always"
        });
        fs::write(
            legacy_true_dir.join("settings.json"),
            serde_json::to_vec_pretty(&legacy_true).unwrap(),
        )
        .unwrap();
        let store_true = DesktopStore::open(&legacy_true_dir).expect("open legacy true");
        let loaded_true = store_true.get_settings();
        assert_eq!(loaded_true.privacy_curtain_policy, PrivacyCurtainPolicy::Always);
        assert!(loaded_true.privacy_curtain);
        assert!(loaded_true.migrated_privacy_policy_v1);
        assert_eq!(loaded_true.auto_lock_on_disconnect, AutoLockPolicy::Auto);
        assert!(loaded_true.migrated_auto_lock_policy_v1);

        // Explicit change to Off + Always persists across reopen after migration.
        let upd = store_true
            .update_settings(SettingsPatch {
                privacy_curtain_policy: Some(PrivacyCurtainPolicy::Off),
                auto_lock_on_disconnect: Some(AutoLockPolicy::Always),
                ..Default::default()
            })
            .expect("set explicit off + always");
        assert_eq!(upd.settings.privacy_curtain_policy, PrivacyCurtainPolicy::Off);
        assert!(!upd.settings.privacy_curtain);
        assert_eq!(upd.settings.auto_lock_on_disconnect, AutoLockPolicy::Always);
        drop(store_true);

        let reopened_true = DesktopStore::open(&legacy_true_dir).expect("reopen legacy true");
        assert_eq!(
            reopened_true.get_settings().privacy_curtain_policy,
            PrivacyCurtainPolicy::Off
        );
        assert!(!reopened_true.get_settings().privacy_curtain);
        assert_eq!(
            reopened_true.get_settings().auto_lock_on_disconnect,
            AutoLockPolicy::Always
        );
        let _ = fs::remove_dir_all(&legacy_true_dir);

        // 3. Legacy settings.json with privacyCurtain: false and autoLockOnDisconnect: "if_was_locked"
        //    migrates privacy_curtain_policy -> Auto and preserves IfWasLocked (and Never).
        let legacy_false_dir = temp_test_dir("policy-v1-legacy-false");
        fs::create_dir_all(&legacy_false_dir).expect("create legacy_false_dir");
        let legacy_false = serde_json::json!({
            "listenPort": 21120,
            "lanDiscovery": true,
            "deviceName": "Legacy-False",
            "language": "en",
            "theme": "light",
            "allowIncoming": true,
            "acceptMethods": { "password": true, "approve": true },
            "tempPasswordPolicy": "after-session",
            "permanentPasswordSet": false,
            "defaultPermissions": { "control": true, "clipboard": true, "files": true, "audio": true, "terminal": true },
            "quality": { "preset": "balanced", "bitrateKbps": null, "fps": null, "codec": "auto" },
            "autoStart": false,
            "shareAudio": true,
            "clipboardSync": true,
            "viewer": { "scaleMode": "fit", "showStats": false, "touchMode": "touchpad" },
            "privacyCurtain": false,
            "autoLockOnDisconnect": "if_was_locked"
        });
        fs::write(
            legacy_false_dir.join("settings.json"),
            serde_json::to_vec_pretty(&legacy_false).unwrap(),
        )
        .unwrap();
        let store_false = DesktopStore::open(&legacy_false_dir).expect("open legacy false");
        let loaded_false = store_false.get_settings();
        assert_eq!(loaded_false.privacy_curtain_policy, PrivacyCurtainPolicy::Auto);
        assert!(!loaded_false.privacy_curtain);
        assert!(loaded_false.migrated_privacy_policy_v1);
        assert_eq!(loaded_false.auto_lock_on_disconnect, AutoLockPolicy::IfWasLocked);
        assert!(loaded_false.migrated_auto_lock_policy_v1);
        let _ = fs::remove_dir_all(&legacy_false_dir);
    }

    #[test]
    fn store_recovers_corrupted_primary_files_from_bak_without_data_loss() {
        let dir = temp_test_dir("bak-recovery");
        let store1 = DesktopStore::open(&dir).expect("open initial store");
        let orig_fp = store1.identity_keypair().fingerprint();
        let orig_cid = store1.client_id();

        store1
            .update_settings(SettingsPatch {
                device_name: Some("Backup-Host".to_string()),
                ..Default::default()
            })
            .expect("write settings twice to populate .bak");
        store1
            .update_settings(SettingsPatch {
                language: Some(Language::En),
                ..Default::default()
            })
            .expect("second settings write produces settings.json.bak");
        store1
            .set_permanent_password(Some("secret-1".to_string()))
            .expect("first permanent pw");
        store1
            .set_permanent_password(Some("secret-2".to_string()))
            .expect("second permanent pw produces secrets.json.bak");
        store1
            .add_recent(RecentEntry {
                addr: "10.0.0.1".to_string(),
                alt_addrs: None,
                fingerprint: Some("0011223344556677".to_string()),
                mac: None,
                name: "Node-A".to_string(),
                platform: Platform::Linux,
                last_connected: 100,
            })
            .expect("first library write");
        store1
            .add_recent(RecentEntry {
                addr: "10.0.0.2".to_string(),
                alt_addrs: None,
                fingerprint: Some("8899aabbccddeeff".to_string()),
                mac: None,
                name: "Node-B".to_string(),
                platform: Platform::Windows,
                last_connected: 200,
            })
            .expect("second library write produces library.json.bak");
        drop(store1);

        assert!(dir.join("settings.json.bak").is_file());
        assert!(dir.join("secrets.json.bak").is_file());
        assert!(dir.join("library.json.bak").is_file());

        // Truncate/corrupt all three primary files
        fs::write(dir.join("settings.json"), b"{\"listenPort\": ").unwrap();
        fs::write(dir.join("secrets.json"), b"{corrupt").unwrap();
        fs::write(dir.join("library.json"), b"").unwrap();

        let recovered = DesktopStore::open(&dir).expect("recover all three files from .bak");
        assert_eq!(recovered.identity_keypair().fingerprint(), orig_fp);
        assert_eq!(recovered.client_id(), orig_cid);
        assert_eq!(recovered.get_settings().device_name, "Backup-Host");
        assert_eq!(recovered.permanent_password().as_deref(), Some("secret-1"));
        assert_eq!(recovered.list_recents().len(), 1);

        // Primary files should now be valid JSON again (restored from .bak)
        let raw_settings = fs::read(dir.join("settings.json")).unwrap();
        assert!(serde_json::from_slice::<Settings>(&raw_settings).is_ok());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn store_quarantines_corrupt_files_when_bak_is_missing_or_also_corrupt() {
        let dir = temp_test_dir("quarantine");
        let store1 = DesktopStore::open(&dir).expect("open initial store");
        store1
            .update_settings(SettingsPatch {
                device_name: Some("Before-Corruption".to_string()),
                ..Default::default()
            })
            .expect("write settings");
        drop(store1);

        // Corrupt primary settings.json and remove/corrupt its .bak, and corrupt secrets.json
        fs::write(dir.join("settings.json"), b"not-valid-json").unwrap();
        fs::write(dir.join("settings.json.bak"), b"also-corrupt").unwrap();
        fs::write(dir.join("secrets.json"), b"truncated-secrets").unwrap();
        let _ = fs::remove_file(dir.join("secrets.json.bak"));

        let reopened = DesktopStore::open(&dir).expect("quarantine corrupt files and regenerate");
        assert_ne!(reopened.get_settings().device_name, "Before-Corruption");

        let entries: Vec<String> = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        let settings_quarantine = entries
            .iter()
            .find(|n| n.starts_with("settings.json.corrupt."))
            .expect("settings.json must be quarantined");
        let secrets_quarantine = entries
            .iter()
            .find(|n| n.starts_with("secrets.json.corrupt."))
            .expect("secrets.json must be quarantined");
        assert_eq!(
            fs::read(dir.join(settings_quarantine)).unwrap(),
            b"not-valid-json"
        );
        assert_eq!(
            fs::read(dir.join(secrets_quarantine)).unwrap(),
            b"truncated-secrets"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn store_keeps_in_memory_state_unchanged_when_disk_write_fails() {
        let dir = temp_test_dir("write-fail-invariance");
        let store = DesktopStore::open(&dir).expect("open store");
        store
            .update_settings(SettingsPatch {
                device_name: Some("Stable-Device".to_string()),
                ..Default::default()
            })
            .expect("initial update");
        store
            .set_permanent_password(Some("initial-secret".to_string()))
            .expect("initial permanent password");

        // Replace settings.json with a directory so fs::rename(..., settings_path) fails deterministically
        fs::remove_file(dir.join("settings.json")).unwrap();
        fs::create_dir(dir.join("settings.json")).unwrap();

        let err_update = store.update_settings(SettingsPatch {
            device_name: Some("Should-Not-Stick".to_string()),
            language: Some(Language::En),
            ..Default::default()
        });
        assert!(err_update.is_err(), "update_settings must fail when target is a directory");
        assert_eq!(store.get_settings().device_name, "Stable-Device");
        assert_eq!(store.get_settings().language, Language::ZhCn);

        let err_pw = store.set_permanent_password(Some("new-secret-should-rollback".to_string()));
        assert!(err_pw.is_err(), "set_permanent_password must fail when settings.json write fails");
        assert_eq!(
            store.permanent_password().as_deref(),
            Some("initial-secret"),
            "in-memory permanent password must remain unchanged on write failure"
        );
        assert!(store.get_settings().permanent_password_set);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn vdd_guide_flags_default_false_for_legacy_settings_and_persist_round_trip() {
        let dir = temp_test_dir("vdd-guide-flags");
        fs::create_dir_all(&dir).expect("create vdd guide test dir");
        let legacy_json = serde_json::json!({
            "listenPort": 21120,
            "lanDiscovery": true,
            "deviceName": "Legacy-Vdd-Flags",
            "language": "zh-CN",
            "theme": "light",
            "allowIncoming": true,
            "acceptMethods": { "password": true, "approve": true },
            "tempPasswordPolicy": "after-session",
            "permanentPasswordSet": false,
            "defaultPermissions": { "control": true, "clipboard": true, "files": true, "audio": true, "terminal": true },
            "quality": { "preset": "balanced", "bitrateKbps": null, "fps": null, "codec": "auto" },
            "autoStart": false,
            "shareAudio": true,
            "clipboardSync": true,
            "viewer": { "scaleMode": "fit", "showStats": false, "touchMode": "touchpad" }
        });
        fs::write(
            dir.join("settings.json"),
            serde_json::to_vec_pretty(&legacy_json).unwrap(),
        )
        .expect("write legacy settings.json");

        let store = DesktopStore::open(&dir).expect("open legacy store");
        let initial = store.get_settings();
        assert_eq!(initial.device_name, "Legacy-Vdd-Flags");
        assert!(!initial.vdd_guide_seen);
        assert!(!initial.vdd_banner_dismissed);

        let updated = store
            .update_settings(SettingsPatch {
                vdd_guide_seen: Some(true),
                vdd_banner_dismissed: Some(true),
                ..Default::default()
            })
            .expect("update vdd guide flags");
        assert!(updated.settings.vdd_guide_seen);
        assert!(updated.settings.vdd_banner_dismissed);
        drop(store);

        let reopened = DesktopStore::open(&dir).expect("reopen store");
        let persisted = reopened.get_settings();
        assert!(persisted.vdd_guide_seen);
        assert!(persisted.vdd_banner_dismissed);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn library_coalesces_legacy_rows_and_promotes_the_connected_nic() {
        let dir = temp_test_dir("dual-nic");
        let fp = "a".repeat(16);
        let gateway = "192.168.1.1:21120";
        let a = "192.168.1.30:21120";
        let b = "10.0.0.30:21120";
        let recent = RecentEntry {
            addr: gateway.into(), alt_addrs: Some(vec![a.into()]),
            fingerprint: Some(fp.to_uppercase()), mac: None, name: "Host".into(),
            platform: Platform::Linux, last_connected: 2,
        };
        let bookmark = AddressBookEntry {
            id: "first".into(), alias: "Saved".into(), note: Some("Keep".into()),
            addr: a.into(), alt_addrs: None, fingerprint: Some(fp.clone()), mac: None, platform: None,
        };
        let legacy = LibraryData {
            recents: vec![RecentEntry { addr: a.into(), fingerprint: None, last_connected: 1, ..recent.clone() }, recent.clone()],
            address_book: vec![bookmark.clone(), AddressBookEntry { id: "second".into(), addr: b.into(), ..bookmark.clone() }],
        };
        fs::create_dir_all(&dir).unwrap();
        write_atomic_json(&dir.join("library.json"), &legacy).unwrap();
        let store = DesktopStore::open(&dir).unwrap();
        assert_eq!(store.list_recents().len(), 1);
        assert_eq!(store.list_address_book().len(), 1);
        let peer = iwr_lan::LanPeer {
            fingerprint: fp.clone(), name: "Host".into(), platform: Platform::Linux,
            port: 21120, addrs: vec![a.into(), b.into()], mac: None, last_seen_ms: 1,
        };
        store.merge_discovered_peers(&[peer]).unwrap();
        assert_eq!(store.list_recents()[0].addr, a);
        store.add_recent(RecentEntry { addr: b.into(), fingerprint: None, alt_addrs: None, ..recent }).unwrap();
        store.upsert_address_book(AddressBookEntry {
            id: "third".into(), alias: "Broadcast".into(), addr: b.into(), fingerprint: None, note: None, ..bookmark
        }).unwrap();
        let reopened = DesktopStore::open(&dir).unwrap();
        let rows = reopened.list_recents();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].addr, b);
        assert_eq!(rows[0].alt_addrs, Some(vec![a.into()]));
        assert_eq!(rows[0].fingerprint.as_ref(), Some(&fp));
        let book = reopened.list_address_book();
        assert_eq!(book.len(), 1);
        assert_eq!(book[0].id, "first");
        assert_eq!(book[0].alias, "Saved");
        assert_eq!(book[0].note.as_deref(), Some("Keep"));
        assert_eq!(book[0].alt_addrs, Some(vec![a.into()]));
        assert_eq!(book[0].fingerprint.as_ref(), Some(&fp));

        // Editing an existing bookmark by id preserves explicit clearing of mac and note.
        reopened
            .upsert_address_book(AddressBookEntry {
                id: "first".into(),
                alias: "WithMac".into(),
                note: Some("HasNote".into()),
                addr: b.into(),
                alt_addrs: None,
                fingerprint: Some(fp.clone()),
                mac: Some("aa:bb:cc:dd:ee:ff".into()),
                platform: None,
            })
            .unwrap();
        let with_mac = reopened.list_address_book();
        assert_eq!(with_mac[0].mac.as_deref(), Some("AA:BB:CC:DD:EE:FF"));
        assert_eq!(with_mac[0].note.as_deref(), Some("HasNote"));
        reopened
            .upsert_address_book(AddressBookEntry {
                id: "first".into(),
                alias: "Cleared".into(),
                note: None,
                addr: b.into(),
                alt_addrs: None,
                fingerprint: Some(fp.clone()),
                mac: None,
                platform: None,
            })
            .unwrap();
        let cleared = reopened.list_address_book();
        assert_eq!(cleared.len(), 1);
        assert_eq!(cleared[0].alias, "Cleared");
        assert_eq!(cleared[0].mac, None);
        assert_eq!(cleared[0].note, None);
        assert_eq!(cleared[0].alt_addrs, Some(vec![a.into()]));
        let _ = fs::remove_dir_all(dir);
    }
    #[test]
    fn merge_discovered_peer_macs_auto_learns_by_fingerprint_and_persists() {
        let dir = temp_test_dir("wol-mac-merge");
        let store = DesktopStore::open(&dir).expect("open store");

        store
            .upsert_address_book(AddressBookEntry {
                id: "ab-1".to_string(),
                addr: "192.168.1.40:21120".to_string(),
                alt_addrs: None,
                fingerprint: Some("1122334455667788".to_string()),
                mac: None,
                alias: "Studio PC".to_string(),
                platform: Some(Platform::Windows),
                note: None,
            })
            .expect("upsert book");
        store
            .add_recent(RecentEntry {
                addr: "192.168.1.40:21120".to_string(),
                alt_addrs: None,
                fingerprint: Some("1122334455667788".to_string()),
                mac: None,
                name: "Studio PC".to_string(),
                platform: Platform::Windows,
                last_connected: 1_000,
            })
            .expect("add recent");

        let peers = vec![
            iwr_lan::LanPeer {
                fingerprint: "1122334455667788".to_string(),
                name: "Studio PC".to_string(),
                platform: Platform::Windows,
                port: 21120,
                addrs: vec!["192.168.1.40:21120".to_string()],
                mac: Some("a0-b1-c2-d3-e4-f5".to_string()),
                last_seen_ms: 2_000,
            },
            iwr_lan::LanPeer {
                fingerprint: "9999888877776666".to_string(),
                name: "Unrelated".to_string(),
                platform: Platform::Linux,
                port: 21120,
                addrs: vec!["192.168.1.41:21120".to_string()],
                mac: Some("11:22:33:44:55:66".to_string()),
                last_seen_ms: 2_000,
            },
        ];

        let (recents_changed, book_changed) =
            store.merge_discovered_peers(&peers).expect("merge macs");
        assert!(recents_changed);
        assert!(book_changed);

        // Second merge with identical MAC is an idempotent no-op.
        let (recents_changed2, book_changed2) = store
            .merge_discovered_peers(&peers)
            .expect("idempotent merge");
        assert!(!recents_changed2);
        assert!(!book_changed2);

        drop(store);
        let reopened = DesktopStore::open(&dir).expect("reopen store");
        assert_eq!(
            reopened.list_address_book()[0].mac.as_deref(),
            Some("A0:B1:C2:D3:E4:F5")
        );
        assert_eq!(
            reopened.list_recents()[0].mac.as_deref(),
            Some("A0:B1:C2:D3:E4:F5")
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
