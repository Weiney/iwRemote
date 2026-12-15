use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

pub use crate::updater_http::{download_to_path, fetch_bytes, validate_update_url, TransportPolicy, MAX_ASSET_BYTES, MAX_CHECKSUM_BYTES, MAX_JSON_BYTES};
pub use crate::updater_install::{backup_path_for, cleanup_stale_update_backups, cleanup_stale_update_backups_for, install_staged_update, install_staged_update_to, macos_app_bundle_from_exe, remove_best_effort, stage_dir_for_version, InstallOutcome};
pub use crate::updater_verify::{decode_hex_fixed, parse_sha256_sums, verify_ed25519_detached, verify_staged_file_sha256, SemVer, DEFAULT_UPDATER_PUBLIC_KEY, SHA256SUMS_ASSET_NAME, SHA256SUMS_SIG_ASSET_NAME};

pub const DEFAULT_RELEASE_API_URL: &str = "https://api.github.com/repos/Weiney/iwRemote/releases/latest";

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct GithubAsset {
    pub name: String,
    pub browser_download_url: String,
    #[serde(default)]
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct GithubRelease {
    pub tag_name: String,
    #[serde(default)]
    pub html_url: Option<String>,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub draft: bool,
    #[serde(default)]
    pub assets: Vec<GithubAsset>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlatformAssetTarget {
    MacosArm64 { in_app_bundle: bool },
    MacosX64 { in_app_bundle: bool },
    WindowsX64,
    LinuxX64,
    Unsupported,
}

impl PlatformAssetTarget {
    pub fn detect_current() -> Self {
        let exe = std::env::current_exe().ok();
        Self::detect_for_os_arch(std::env::consts::OS, std::env::consts::ARCH, exe.as_deref())
    }

    pub fn detect_for_os_arch(os: &str, arch: &str, exe_path: Option<&Path>) -> Self {
        let in_app_bundle = exe_path.and_then(macos_app_bundle_from_exe).is_some();
        match (os, arch) {
            ("macos", "aarch64") => Self::MacosArm64 { in_app_bundle },
            ("macos", "x86_64") => Self::MacosX64 { in_app_bundle },
            ("windows", "x86_64") => Self::WindowsX64,
            ("linux", "x86_64") => Self::LinuxX64,
            _ => Self::Unsupported,
        }
    }

    pub const fn candidate_asset_names(self) -> &'static [&'static str] {
        match self {
            Self::MacosArm64 { in_app_bundle: true } => &["iwRemote-macos-arm64.app.zip", "iwRemote-macos-arm64"],
            Self::MacosArm64 { in_app_bundle: false } => &["iwRemote-macos-arm64", "iwRemote-macos-arm64.app.zip"],
            Self::MacosX64 { in_app_bundle: true } => &["iwRemote-macos-x64.app.zip", "iwRemote-macos-x64"],
            Self::MacosX64 { in_app_bundle: false } => &["iwRemote-macos-x64", "iwRemote-macos-x64.app.zip"],
            Self::WindowsX64 => &["iwRemote-windows-x64.exe"],
            Self::LinuxX64 => &["iwRemote-linux-x64"],
            Self::Unsupported => &[],
        }
    }
}

pub fn select_platform_asset(assets: &[GithubAsset], target: PlatformAssetTarget) -> Option<&GithubAsset> {
    target.candidate_asset_names().iter().find_map(|cand| assets.iter().find(|a| a.name == *cand))
}

#[derive(Debug, Clone)]
pub struct UpdaterConfig {
    pub api_url: String,
    pub allow_loopback_http: bool,
    pub current_version: String,
    pub public_key_hex: Option<String>,
    pub target: PlatformAssetTarget,
}

impl UpdaterConfig {
    pub fn from_env() -> Self {
        Self::from_lookup(|k| std::env::var(k).ok(), PlatformAssetTarget::detect_current())
    }

    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>, target: PlatformAssetTarget) -> Self {
        let custom_api = lookup("IWR_UPDATER_API_URL").map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
        let allow_loopback_http = custom_api.is_some();
        let api_url = custom_api.unwrap_or_else(|| DEFAULT_RELEASE_API_URL.to_string());
        let env_pk = lookup("IWR_UPDATER_PUBLIC_KEY").map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
        let public_key_hex = env_pk.or_else(|| DEFAULT_UPDATER_PUBLIC_KEY.map(str::trim).filter(|v| !v.is_empty()).map(str::to_string));
        Self { api_url, allow_loopback_http, current_version: env!("CARGO_PKG_VERSION").to_string(), public_key_hex, target }
    }

    pub const fn transport_policy(&self) -> TransportPolicy {
        TransportPolicy { allow_loopback_http: self.allow_loopback_http }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateCheckResult {
    pub current_version: String,
    pub latest_version: String,
    pub update_available: bool,
    pub release_tag: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_notes: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset_size: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verified_signature: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInstallResult {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installed_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relaunching: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

pub struct InstallRequest<'a> {
    pub data_dir: &'a Path,
    pub target_override: Option<&'a Path>,
    pub relaunch: bool,
}

struct VerifiedPlan {
    latest_semver: SemVer,
    release: GithubRelease,
    asset: GithubAsset,
    expected_sha256: [u8; 32],
    verified_signature: bool,
}

pub async fn check_for_updates() -> Result<UpdateCheckResult, String> {
    check_for_updates_with_config(&UpdaterConfig::from_env()).await
}

pub async fn check_for_updates_with_config(cfg: &UpdaterConfig) -> Result<UpdateCheckResult, String> {
    let current_semver = SemVer::parse(&cfg.current_version)?;
    let release = fetch_release_manifest(cfg).await?;
    let latest_semver = SemVer::parse(&release.tag_name)?;
    if latest_semver > current_semver {
        let plan = build_verified_plan(cfg, release, latest_semver.clone()).await?;
        return Ok(UpdateCheckResult {
            current_version: current_semver.normalized(),
            latest_version: latest_semver.normalized(),
            update_available: true,
            release_tag: plan.release.tag_name,
            release_url: plan.release.html_url,
            release_notes: plan.release.body,
            asset_name: Some(plan.asset.name),
            asset_size: Some(plan.asset.size),
            verified_signature: Some(plan.verified_signature),
        });
    }
    let matched = select_platform_asset(&release.assets, cfg.target);
    let (asset_name, asset_size) = (matched.map(|a| a.name.clone()), matched.map(|a| a.size));
    let sig_ok = if release.assets.iter().any(|a| a.name == SHA256SUMS_ASSET_NAME) {
        fetch_and_verify_checksums(cfg, &release).await?.1
    } else if cfg.public_key_hex.is_some() {
        return Err("release is missing required SHA256SUMS.txt asset".to_string());
    } else {
        false
    };
    Ok(UpdateCheckResult {
        current_version: current_semver.normalized(),
        latest_version: latest_semver.normalized(),
        update_available: false,
        release_tag: release.tag_name,
        release_url: release.html_url,
        release_notes: release.body,
        asset_name,
        asset_size,
        verified_signature: Some(sig_ok),
    })
}

pub async fn install_update(data_dir: &Path, relaunch: bool) -> Result<UpdateInstallResult, String> {
    install_update_with_config(&UpdaterConfig::from_env(), InstallRequest { data_dir, target_override: None, relaunch }).await
}

pub async fn install_update_with_config(cfg: &UpdaterConfig, req: InstallRequest<'_>) -> Result<UpdateInstallResult, String> {
    let current_semver = SemVer::parse(&cfg.current_version)?;
    let release = fetch_release_manifest(cfg).await?;
    let latest_semver = SemVer::parse(&release.tag_name)?;
    if latest_semver <= current_semver {
        return Err(format!("already up to date ({})", current_semver.normalized()));
    }
    let plan = build_verified_plan(cfg, release, latest_semver).await?;
    let normalized_ver = plan.latest_semver.normalized();
    let stage_dir = stage_dir_for_version(req.data_dir, &normalized_ver)?;
    fs::create_dir_all(&stage_dir).map_err(|e| format!("failed creating {}: {e}", stage_dir.display()))?;
    let part_path = stage_dir.join(format!("{}.part", plan.asset.name));
    let final_staged = stage_dir.join(&plan.asset.name);
    remove_best_effort(&part_path);
    remove_best_effort(&final_staged);
    download_to_path(&plan.asset.browser_download_url, &part_path, cfg.transport_policy()).await?;
    verify_staged_file_sha256(&part_path, &plan.expected_sha256)?;
    fs::rename(&part_path, &final_staged).map_err(|e| {
        remove_best_effort(&part_path);
        format!("failed finalizing staged asset {}: {e}", final_staged.display())
    })?;
    let outcome = match req.target_override {
        Some(target) => install_staged_update_to(&final_staged, target, req.relaunch)?,
        None => install_staged_update(&final_staged, req.relaunch)?,
    };
    remove_best_effort(&stage_dir);
    Ok(UpdateInstallResult {
        ok: true,
        installed_version: Some(normalized_ver),
        relaunching: Some(outcome.relaunched),
        error: None,
    })
}

async fn fetch_release_manifest(cfg: &UpdaterConfig) -> Result<GithubRelease, String> {
    let raw = fetch_bytes(&cfg.api_url, MAX_JSON_BYTES, cfg.transport_policy()).await?;
    let release: GithubRelease = serde_json::from_slice(&raw)
        .map_err(|e| format!("invalid GitHub Release manifest JSON: {e}"))?;
    if release.draft {
        return Err("latest release manifest is marked as draft".to_string());
    }
    Ok(release)
}

async fn fetch_and_verify_checksums(cfg: &UpdaterConfig, release: &GithubRelease) -> Result<(BTreeMap<String, [u8; 32]>, bool), String> {
    let sums_asset = release.assets.iter().find(|a| a.name == SHA256SUMS_ASSET_NAME)
        .ok_or_else(|| "release is missing required SHA256SUMS.txt asset".to_string())?;
    let sums_bytes = fetch_bytes(&sums_asset.browser_download_url, MAX_CHECKSUM_BYTES, cfg.transport_policy()).await?;
    let verified_sig = if let Some(ref pk_hex) = cfg.public_key_hex {
        let sig_asset = release.assets.iter().find(|a| a.name == SHA256SUMS_SIG_ASSET_NAME)
            .ok_or_else(|| "release is missing required SHA256SUMS.txt.sig signature asset".to_string())?;
        let sig_bytes = fetch_bytes(&sig_asset.browser_download_url, MAX_CHECKSUM_BYTES, cfg.transport_policy()).await?;
        verify_ed25519_detached(&sums_bytes, &sig_bytes, pk_hex)?;
        true
    } else {
        false
    };
    Ok((parse_sha256_sums(&sums_bytes)?, verified_sig))
}

async fn build_verified_plan(cfg: &UpdaterConfig, release: GithubRelease, latest_semver: SemVer) -> Result<VerifiedPlan, String> {
    let asset = select_platform_asset(&release.assets, cfg.target).cloned()
        .ok_or_else(|| "no matching platform binary asset found in release".to_string())?;
    let (checksums, verified_signature) = fetch_and_verify_checksums(cfg, &release).await?;
    let expected_sha256 = checksums.get(&asset.name).copied()
        .ok_or_else(|| format!("SHA256SUMS.txt has no entry for '{}'", asset.name))?;
    Ok(VerifiedPlan { latest_semver, release, asset, expected_sha256, verified_signature })
}
