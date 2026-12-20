use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use iwr_protocol::{DisplayInfo, Platform, SessionMode};
use serde::{Deserialize, Serialize};

static SNAPSHOT_TMP_SEQ: AtomicU64 = AtomicU64::new(1);
#[cfg(target_os = "macos")]
static SNUG_WAKE_LOCK: Mutex<Option<Instant>> = Mutex::new(None);
#[cfg(target_os = "macos")]
static SNUG_INSTALLED_CACHE: Mutex<Option<(Instant, bool)>> = Mutex::new(None);
#[cfg(target_os = "macos")]
const SNUG_INSTALLED_CACHE_TTL: Duration = Duration::from_secs(15);
#[cfg(target_os = "macos")]
const SNUG_SUBPROCESS_TIMEOUT: Duration = Duration::from_millis(2000);

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn run_command_with_timeout(
    cmd: &mut Command,
    timeout: Duration,
    capture_stdout: bool,
) -> io::Result<Output> {
    cmd.stdin(Stdio::null()).stderr(Stdio::null());
    if capture_stdout {
        cmd.stdout(Stdio::piped());
    } else {
        cmd.stdout(Stdio::null());
    }
    let mut child = cmd.spawn()?;
    let stdout_handle = child.stdout.take().map(|mut pipe| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = pipe.read_to_end(&mut buf);
            buf
        })
    });
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let stdout = stdout_handle
                    .and_then(|h| h.join().ok())
                    .unwrap_or_default();
                return Ok(Output {
                    status,
                    stdout,
                    stderr: Vec::new(),
                });
            }
            Ok(None) => {
                let now = Instant::now();
                if now >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "subprocess timed out",
                    ));
                }
                let step = deadline
                    .saturating_duration_since(now)
                    .min(Duration::from_millis(15));
                std::thread::sleep(step);
            }
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(err);
            }
        }
    }
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn is_snug_display(d: &DisplayInfo) -> bool {
    d.name.to_ascii_lowercase().contains("snug") || d.id.to_ascii_lowercase().contains("snug")
}

pub fn pick_snug_display(displays: &[DisplayInfo]) -> Option<&DisplayInfo> {
    displays.iter().find(|d| is_snug_display(d))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnugFormFactor {
    Phone,
    TabletOrDesktop,
}

fn target_logical_dims(target_phys_w: u32, target_phys_h: u32, target_scale: f64) -> (f64, f64) {
    let t_scale = if target_scale.is_finite() && target_scale > 0.25 {
        target_scale.clamp(1.0, 4.0)
    } else {
        1.0
    };
    (
        f64::from(target_phys_w) / t_scale,
        f64::from(target_phys_h) / t_scale,
    )
}

fn display_logical_dims(d: &DisplayInfo) -> (f64, f64) {
    let d_scale = if d.scale_factor.is_finite() && d.scale_factor > 0.25 {
        d.scale_factor.clamp(1.0, 4.0)
    } else {
        2.0
    };
    (
        f64::from(d.width.max(1)) / d_scale,
        f64::from(d.height.max(1)) / d_scale,
    )
}

pub fn classify_controller(
    target_phys_w: u32,
    target_phys_h: u32,
    target_scale: f64,
) -> SnugFormFactor {
    let (tl_w, tl_h) = target_logical_dims(target_phys_w, target_phys_h, target_scale);
    if tl_w.min(tl_h) < 580.0 {
        SnugFormFactor::Phone
    } else {
        SnugFormFactor::TabletOrDesktop
    }
}

pub fn classify_snug_display(d: &DisplayInfo) -> SnugFormFactor {
    let lower = d.name.to_ascii_lowercase();
    if lower.contains("ipad") || lower.contains("平板") || lower.contains("tablet") {
        return SnugFormFactor::TabletOrDesktop;
    }
    if lower.contains("手机") || lower.contains("phone") || lower.contains("iphone") {
        return SnugFormFactor::Phone;
    }
    let (dl_w, dl_h) = display_logical_dims(d);
    let min_dim = dl_w.min(dl_h);
    let max_dim = dl_w.max(dl_h);
    if min_dim < 580.0 && (max_dim / min_dim.max(1.0)) > 1.58 {
        SnugFormFactor::Phone
    } else {
        SnugFormFactor::TabletOrDesktop
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SnugConfiguredScreen {
    pub name: String,
    pub form_factor: SnugFormFactor,
    pub orientation_landscape: Option<bool>,
    pub base_width: Option<f64>,
}

pub fn parse_snug_configured_screens(json_str: &str) -> Vec<SnugConfiguredScreen> {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(json_str) else {
        return Vec::new();
    };
    let Some(screens) = v.get("screens").and_then(|s| s.as_array()) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(screens.len());
    for entry in screens {
        if entry.get("enabled").and_then(|e| e.as_bool()) == Some(false) {
            continue;
        }
        let name = entry
            .get("name")
            .and_then(|n| n.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let form_factor = match entry
            .pointer("/device/kind")
            .and_then(|k| k.as_str())
            .map(|k| k.trim().to_ascii_lowercase())
            .as_deref()
        {
            Some("phone") => SnugFormFactor::Phone,
            Some("tablet") => SnugFormFactor::TabletOrDesktop,
            _ => {
                let is_phone_id = entry
                    .get("id")
                    .and_then(|s| s.as_str())
                    .is_some_and(|s| s.trim().eq_ignore_ascii_case("phone"));
                let lower = name.to_ascii_lowercase();
                let is_phone_name =
                    lower.contains("手机") || lower.contains("phone") || lower.contains("iphone");
                if is_phone_id || is_phone_name {
                    SnugFormFactor::Phone
                } else {
                    SnugFormFactor::TabletOrDesktop
                }
            }
        };
        let orientation_landscape = entry
            .get("orientation")
            .and_then(|o| o.as_str())
            .and_then(|o| match o.trim().to_ascii_lowercase().as_str() {
                "landscape" => Some(true),
                "portrait" => Some(false),
                _ => None,
            });
        let base_width = entry
            .get("baseWidth")
            .and_then(|b| b.as_f64())
            .filter(|b| b.is_finite() && *b >= 200.0 && *b <= 4096.0);
        out.push(SnugConfiguredScreen {
            name,
            form_factor,
            orientation_landscape,
            base_width,
        });
    }
    out
}

pub fn load_snug_configured_screens() -> Vec<SnugConfiguredScreen> {
    if let Some(override_path) = std::env::var_os("IWR_SNUG_CONFIG_PATH")
        .map(|v| v.to_string_lossy().trim().to_string())
        .filter(|s| !s.is_empty())
    {
        return fs::read_to_string(override_path)
            .ok()
            .map(|raw| parse_snug_configured_screens(&raw))
            .unwrap_or_default();
    }
    #[cfg(target_os = "macos")]
    {
        if std::env::var_os("IWR_SNUG_STATE_PATH")
            .filter(|v| !v.is_empty())
            .is_some()
        {
            return Vec::new();
        }
        let fake_capture = std::env::var("IWR_FAKE_CAPTURE")
            .map(|v| matches!(v.trim(), "1" | "true" | "TRUE" | "yes" | "YES"))
            .unwrap_or(false);
        if fake_capture {
            return Vec::new();
        }
        for home in candidate_home_dirs() {
            let cfg_path = home
                .join("Library")
                .join("Application Support")
                .join("Snug")
                .join("config.json");
            if let Ok(raw) = fs::read_to_string(cfg_path) {
                return parse_snug_configured_screens(&raw);
            }
        }
    }
    Vec::new()
}

pub fn is_snug_display_mode_settled(d: &DisplayInfo, configured: &[SnugConfiguredScreen]) -> bool {
    if configured.is_empty() || !is_snug_display(d) {
        return true;
    }
    let (dl_w, dl_h) = display_logical_dims(d);
    let disp_form = classify_snug_display(d);
    let d_name = d.name.trim();
    let disp_landscape = dl_w >= dl_h;

    let matched = configured
        .iter()
        .find(|c| !c.name.is_empty() && !d_name.is_empty() && c.name.eq_ignore_ascii_case(d_name))
        .or_else(|| {
            configured.iter().find(|c| {
                c.form_factor == disp_form && c.orientation_landscape == Some(disp_landscape)
            })
        })
        .or_else(|| configured.iter().find(|c| c.form_factor == disp_form));

    let Some(entry) = matched else {
        return true;
    };
    let Some(expected_bw) = entry.base_width else {
        return true;
    };
    (dl_w - expected_bw).abs() <= 6.0 || (dl_w.min(dl_h) - expected_bw).abs() <= 6.0
}

pub fn is_snug_class_compatible(
    d: &DisplayInfo,
    target_phys_w: u32,
    target_phys_h: u32,
    target_scale: f64,
) -> bool {
    if target_phys_w == 0 || target_phys_h == 0 {
        return true;
    }
    classify_controller(target_phys_w, target_phys_h, target_scale) == classify_snug_display(d)
}

/// Returns `true` when Snug's `config.json` explicitly enables a virtual screen matching the
/// controller's form factor (e.g., an iPad expecting a configured tablet screen while Snug
/// cold-starts its phone screen first).
pub fn snug_config_expects_compatible_display(
    configured: &[SnugConfiguredScreen],
    target_phys_w: u32,
    target_phys_h: u32,
    target_scale: f64,
) -> bool {
    if configured.is_empty() || target_phys_w == 0 || target_phys_h == 0 {
        return false;
    }
    let ctrl_form = classify_controller(target_phys_w, target_phys_h, target_scale);
    configured.iter().any(|s| s.form_factor == ctrl_form)
}

pub struct SnugPollInput<'a> {
    pub displays: &'a [DisplayInfo],
    pub configured: &'a [SnugConfiguredScreen],
    pub target_phys_w: u32,
    pub target_phys_h: u32,
    pub target_scale: f64,
    pub snug_was_running: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SnugPollPlan {
    pub handshake_polls: usize,
    pub ensure_wait_for_better: usize,
    pub ensure_total_polls: usize,
}

/// Computes bounded Snug hotplug polling budgets for handshake and Ensure.
///
/// Avoids multi-second stalls when a Snug display is already active or when Snug's
/// configuration explicitly excludes the controller's form factor (e.g., iPad
/// connecting while only a Snug Phone screen is enabled).
pub fn compute_snug_poll_plan(input: &SnugPollInput<'_>) -> SnugPollPlan {
    let ctrl_form =
        classify_controller(input.target_phys_w, input.target_phys_h, input.target_scale);
    let has_snug_display = input.displays.iter().any(is_snug_display);
    let has_ready_display = input.displays.iter().any(|d| {
        is_snug_display(d)
            && is_snug_class_compatible(
                d,
                input.target_phys_w,
                input.target_phys_h,
                input.target_scale,
            )
            && is_snug_display_mode_settled(d, input.configured)
    });
    if has_ready_display {
        return SnugPollPlan {
            handshake_polls: 0,
            ensure_wait_for_better: 0,
            ensure_total_polls: 0,
        };
    }

    let config_allows_match =
        input.configured.is_empty() || input.configured.iter().any(|s| s.form_factor == ctrl_form);
    if !config_allows_match {
        if has_snug_display || input.snug_was_running {
            return SnugPollPlan {
                handshake_polls: 0,
                ensure_wait_for_better: 0,
                ensure_total_polls: if has_snug_display { 0 } else { 4 },
            };
        }
        return SnugPollPlan {
            handshake_polls: 8,
            ensure_wait_for_better: 0,
            ensure_total_polls: 8,
        };
    }

    if has_snug_display || input.snug_was_running {
        SnugPollPlan {
            handshake_polls: 8,
            ensure_wait_for_better: 4,
            ensure_total_polls: 8,
        }
    } else {
        SnugPollPlan {
            handshake_polls: 38,
            ensure_wait_for_better: 24,
            ensure_total_polls: 30,
        }
    }
}

pub fn score_snug_display_match(
    d: &DisplayInfo,
    target_phys_w: u32,
    target_phys_h: u32,
    target_scale: f64,
) -> f64 {
    if target_phys_w == 0 || target_phys_h == 0 {
        return 0.0;
    }
    let (tl_w, tl_h) = target_logical_dims(target_phys_w, target_phys_h, target_scale);
    let (dl_w, dl_h) = display_logical_dims(d);

    let class_penalty = if is_snug_class_compatible(d, target_phys_w, target_phys_h, target_scale) {
        0.0
    } else {
        20.0
    };
    let t_intrinsic = (tl_w.max(tl_h) / tl_w.min(tl_h).max(1.0)).max(1.0);
    let d_intrinsic = (dl_w.max(dl_h) / dl_w.min(dl_h).max(1.0)).max(1.0);
    let shape_err = (d_intrinsic / t_intrinsic).ln().abs() * 8.0;
    let phys_area_err = ((f64::from(d.width.max(1)) * f64::from(d.height.max(1)))
        / (f64::from(target_phys_w.max(1)) * f64::from(target_phys_h.max(1))))
    .ln()
    .abs()
        * 2.5;
    let logical_area_err = ((dl_w * dl_h) / (tl_w.max(1.0) * tl_h.max(1.0)))
        .ln()
        .abs()
        * 2.5;
    let orient_penalty = if (d.width >= d.height) == (target_phys_w >= target_phys_h) {
        0.0
    } else {
        6.0
    };

    class_penalty + shape_err + phys_area_err + logical_area_err + orient_penalty
}

pub fn pick_best_snug_display(
    displays: &[DisplayInfo],
    target_phys_w: u32,
    target_phys_h: u32,
    target_scale: f64,
) -> Option<String> {
    let mut snug = displays.iter().filter(|d| is_snug_display(d));
    if target_phys_w == 0 || target_phys_h == 0 {
        return snug.next().map(|d| d.id.clone());
    }
    snug.min_by(|a, b| {
        score_snug_display_match(a, target_phys_w, target_phys_h, target_scale).total_cmp(
            &score_snug_display_match(b, target_phys_w, target_phys_h, target_scale),
        )
    })
    .map(|d| d.id.clone())
}

pub fn pick_snug_display_for_aspect(
    displays: &[DisplayInfo],
    controller_width: u32,
    controller_height: u32,
) -> Option<&DisplayInfo> {
    let best_id = pick_best_snug_display(displays, controller_width, controller_height, 1.0)?;
    displays.iter().find(|d| d.id == best_id)
}

pub fn parse_cg_display_id(id: &str) -> Option<u32> {
    id.strip_prefix("cg-")?.parse::<u32>().ok()
}

#[cfg(target_os = "macos")]
fn candidate_home_dirs() -> Vec<PathBuf> {
    let mut homes = Vec::new();
    if let Some(home) = std::env::var_os("HOME") {
        let p = PathBuf::from(home);
        if !p.as_os_str().is_empty() {
            homes.push(p);
        }
    }
    #[cfg(target_os = "macos")]
    if let Some(pw_home) = macos_posix::home_dir_from_pwuid() {
        if !homes.contains(&pw_home) {
            homes.push(pw_home);
        }
    }
    homes
}

#[cfg(any(target_os = "macos", test))]
fn parse_snug_ps_output(stdout: &str) -> Vec<(i32, Option<PathBuf>)> {
    let mut out = Vec::new();
    for line in stdout.lines() {
        let trimmed = line.trim();
        let Some((pid_str, comm_raw)) = trimmed.split_once(char::is_whitespace) else {
            continue;
        };
        let Ok(pid) = pid_str.trim().parse::<i32>() else {
            continue;
        };
        if pid <= 1 {
            continue;
        }
        let comm = comm_raw.trim();
        if let Some(bundle_prefix) = comm.strip_suffix("/Contents/MacOS/Snug") {
            if bundle_prefix == "Snug.app" || bundle_prefix.ends_with("/Snug.app") {
                out.push((pid, Some(PathBuf::from(bundle_prefix))));
            }
        } else if comm == "Snug" {
            out.push((pid, None));
        }
    }
    out
}

#[cfg(target_os = "macos")]
fn query_snug_processes() -> Vec<(i32, Option<PathBuf>)> {
    let mut cmd = Command::new("/bin/ps");
    cmd.args(["-xo", "pid=,comm="]);
    let Ok(output) = run_command_with_timeout(&mut cmd, SNUG_SUBPROCESS_TIMEOUT, true) else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    parse_snug_ps_output(&String::from_utf8_lossy(&output.stdout))
}

pub fn resolve_snug_app_path() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        let sys_app = PathBuf::from("/Applications/Snug.app");
        if sys_app.exists() {
            return Some(sys_app);
        }
        for home in candidate_home_dirs() {
            let user_app = home.join("Applications").join("Snug.app");
            if user_app.exists() {
                return Some(user_app);
            }
        }
        for (_, bundle_opt) in query_snug_processes() {
            if let Some(bundle) = bundle_opt {
                if bundle.exists() {
                    return Some(bundle);
                }
            }
        }
        let mut mdfind_cmd = Command::new("/usr/bin/mdfind");
        mdfind_cmd.arg("kMDItemCFBundleIdentifier == 'com.zephyr4123.snug'");
        if let Ok(output) =
            run_command_with_timeout(&mut mdfind_cmd, SNUG_SUBPROCESS_TIMEOUT, true)
        {
            if output.status.success() {
                for line in String::from_utf8_lossy(&output.stdout).lines() {
                    let trimmed = line.trim();
                    if trimmed.ends_with(".app") {
                        let candidate = PathBuf::from(trimmed);
                        if candidate.exists() {
                            return Some(candidate);
                        }
                    }
                }
            }
        }
        None
    }
    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}

pub fn is_snug_installed() -> bool {
    #[cfg(target_os = "macos")]
    {
        {
            let guard = SNUG_INSTALLED_CACHE
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some((cached_at, installed)) = *guard {
                if cached_at.elapsed() < SNUG_INSTALLED_CACHE_TTL {
                    return installed;
                }
            }
        }
        let installed = resolve_snug_app_path().is_some() || is_snug_running();
        let mut guard = SNUG_INSTALLED_CACHE
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *guard = Some((Instant::now(), installed));
        installed
    }
    #[cfg(not(target_os = "macos"))]
    {
        std::env::var("IWR_SNUG_MOCK_INSTALLED")
            .map(|v| matches!(v.trim(), "1" | "true" | "TRUE"))
            .unwrap_or(false)
    }
}

pub fn is_snug_running() -> bool {
    #[cfg(target_os = "macos")]
    {
        let mut exact_cmd = Command::new("/usr/bin/pgrep");
        exact_cmd.args(["-x", "Snug"]);
        let exact = run_command_with_timeout(&mut exact_cmd, SNUG_SUBPROCESS_TIMEOUT, false)
            .map(|o| o.status.success())
            .unwrap_or(false);
        if exact {
            return true;
        }
        let mut pattern_cmd = Command::new("/usr/bin/pgrep");
        pattern_cmd.args(["-f", "/Snug.app/Contents/MacOS/Snug"]);
        run_command_with_timeout(&mut pattern_cmd, SNUG_SUBPROCESS_TIMEOUT, false)
            .map(|o| o.status.success())
            .unwrap_or(false)
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

#[cfg(target_os = "macos")]
fn open_snug_bundle(app_path: &Path) -> bool {
    let run_open = |hide_flag: bool| -> bool {
        let mut cmd = Command::new("/usr/bin/open");
        cmd.arg("-g");
        if hide_flag {
            cmd.arg("-j");
        }
        cmd.arg(app_path);
        run_command_with_timeout(&mut cmd, SNUG_SUBPROCESS_TIMEOUT, false)
            .map(|o| o.status.success())
            .unwrap_or(false)
    };

    run_open(true) || run_open(false)
}

pub fn ensure_snug_companion_running() -> bool {
    #[cfg(target_os = "macos")]
    {
        let mut last_launch = SNUG_WAKE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        if is_snug_running() {
            return true;
        }
        if last_launch.is_some_and(|t| t.elapsed() < Duration::from_millis(2000)) {
            return true;
        }
        let Some(app_path) = resolve_snug_app_path() else {
            return false;
        };
        let launched = open_snug_bundle(&app_path);
        if launched {
            *last_launch = Some(Instant::now());
        }
        launched
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

pub fn launch_snug_app() -> bool {
    ensure_snug_companion_running()
}

#[cfg(any(target_os = "macos", test))]
fn snug_config_keeps_screens_ready(json_str: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(json_str)
        .ok()
        .and_then(|v| v.get("keepScreensReady")?.as_bool())
        == Some(true)
}

#[cfg(target_os = "macos")]
fn snug_user_keeps_screens_ready() -> bool {
    for home in candidate_home_dirs() {
        let cfg_path = home
            .join("Library")
            .join("Application Support")
            .join("Snug")
            .join("config.json");
        if let Ok(raw) = fs::read_to_string(cfg_path) {
            if snug_config_keeps_screens_ready(&raw) {
                return true;
            }
        }
    }
    false
}

#[cfg(target_os = "macos")]
fn find_running_snug_pid() -> Option<i32> {
    query_snug_processes()
        .into_iter()
        .find_map(|(pid, bundle_opt)| bundle_opt.map(|_| pid))
}

pub fn request_snug_graceful_teardown() -> bool {
    if cfg!(not(target_os = "macos")) {
        return false;
    }
    if std::env::var_os("IWR_SNUG_STATE_PATH").is_some() {
        return false;
    }
    let fake_capture = std::env::var("IWR_FAKE_CAPTURE")
        .map(|v| matches!(v.trim(), "1" | "true" | "TRUE" | "yes" | "YES"))
        .unwrap_or(false);
    if fake_capture {
        return false;
    }
    #[cfg(target_os = "macos")]
    {
        if snug_user_keeps_screens_ready() {
            return false;
        }
        let Some(pid) = find_running_snug_pid() else {
            return false;
        };
        // SAFETY: `pid` is a validated running Snug process PID (> 1) queried via `/bin/ps`.
        let rc = unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) };
        if rc == 0 {
            let mut last_launch = SNUG_WAKE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            *last_launch = None;
            true
        } else {
            false
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

pub fn detect_snug_companion(displays: &[DisplayInfo]) -> bool {
    detect_snug_companion_with_override(displays, false)
}

pub fn detect_snug_companion_with_override(displays: &[DisplayInfo], fake_override: bool) -> bool {
    if fake_override {
        return true;
    }
    if let Ok(val) = std::env::var("IWR_FAKE_SNUG_COMPANION") {
        match val.trim() {
            "1" | "true" | "TRUE" | "yes" | "YES" => return true,
            "0" | "false" | "FALSE" | "no" | "NO" => return false,
            _ => {}
        }
    }
    #[cfg(target_os = "macos")]
    {
        displays.iter().any(is_snug_display) || is_snug_installed() || is_snug_running()
    }
    #[cfg(not(target_os = "macos"))]
    {
        displays.iter().any(is_snug_display)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientViewport {
    pub width: u32,
    pub height: u32,
    pub scale_factor: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnugControllerSnapshot {
    pub session_id: String,
    pub client_id: String,
    pub name: String,
    pub platform: Platform,
    pub remote_addr: String,
    pub mode: SessionMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub viewport: Option<ClientViewport>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnugObservationSnapshot {
    pub schema_version: u32,
    pub present: bool,
    pub host_pid: u32,
    pub executable_name: String,
    pub bundle_ids: Vec<String>,
    #[serde(default)]
    pub streamed_display: Option<u32>,
    #[serde(default)]
    pub active_display_id: Option<String>,
    pub controllers: Vec<SnugControllerSnapshot>,
    pub updated_at_ms: u64,
}

impl SnugObservationSnapshot {
    pub fn build(
        present: bool,
        active_display_id: Option<String>,
        controllers: Vec<SnugControllerSnapshot>,
    ) -> Self {
        let streamed_display = active_display_id.as_deref().and_then(parse_cg_display_id);
        Self {
            schema_version: 1,
            present,
            host_pid: std::process::id(),
            executable_name: "iwRemote".to_string(),
            bundle_ids: vec![
                "com.iwremote.desktop".to_string(),
                "com.iwremote.client".to_string(),
            ],
            streamed_display,
            active_display_id,
            controllers,
            updated_at_ms: now_epoch_ms(),
        }
    }

    pub fn cleared() -> Self {
        Self::build(false, None, Vec::new())
    }
}

pub fn snapshot_has_desktop_session(snapshot: &SnugObservationSnapshot) -> bool {
    snapshot.present
        && snapshot
            .controllers
            .iter()
            .any(|c| matches!(c.mode, SessionMode::Control | SessionMode::View))
}

#[cfg(target_os = "macos")]
mod macos_posix {
    use std::ffi::{c_char, c_int, c_long, CStr, OsStr};
    use std::mem::MaybeUninit;
    use std::os::unix::ffi::OsStrExt;
    use std::path::PathBuf;
    use std::ptr::null_mut;

    #[repr(C)]
    struct Passwd {
        pw_name: *mut c_char,
        pw_passwd: *mut c_char,
        pw_uid: u32,
        pw_gid: u32,
        pw_change: c_long,
        pw_class: *mut c_char,
        pw_gecos: *mut c_char,
        pw_dir: *mut c_char,
        pw_shell: *mut c_char,
        pw_expire: c_long,
    }

    extern "C" {
        fn getuid() -> u32;
        fn getpwuid_r(
            uid: u32,
            pwd: *mut Passwd,
            buffer: *mut c_char,
            bufsize: usize,
            result: *mut *mut Passwd,
        ) -> c_int;
    }

    pub fn home_dir_from_pwuid() -> Option<PathBuf> {
        let mut pwd = MaybeUninit::<Passwd>::uninit();
        let mut buf = vec![0 as c_char; 4096];
        let mut result: *mut Passwd = null_mut();
        // SAFETY: `getuid()` is thread-safe and requires no preconditions.
        let uid = unsafe { getuid() };
        // SAFETY: `pwd`, `buf`, and `result` are valid writable buffers exclusively owned by this call.
        let rc = unsafe {
            getpwuid_r(
                uid,
                pwd.as_mut_ptr(),
                buf.as_mut_ptr(),
                buf.len(),
                &mut result,
            )
        };
        if rc != 0 || result.is_null() {
            return None;
        }
        // SAFETY: `rc == 0 && !result.is_null()` guarantees `getpwuid_r` initialized `pwd`.
        let pw_dir = unsafe { pwd.assume_init_ref() }.pw_dir;
        if pw_dir.is_null() {
            return None;
        }
        // SAFETY: `pw_dir` points to a NUL-terminated string stored inside `buf`.
        let dir_bytes = unsafe { CStr::from_ptr(pw_dir) }.to_bytes();
        if dir_bytes.is_empty() {
            return None;
        }
        Some(PathBuf::from(OsStr::from_bytes(dir_bytes)))
    }
}

#[cfg(target_os = "macos")]
mod macos_power {
    use std::ffi::{c_char, c_void, CString};
    use std::ptr::null;

    type IOPMAssertionID = u32;
    type IOReturn = i32;

    const K_IOPM_ASSERTION_LEVEL_ON: u32 = 255;
    const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;

    #[link(name = "IOKit", kind = "framework")]
    extern "C" {
        fn IOPMAssertionCreateWithName(
            assertion_type: *const c_void,
            assertion_level: u32,
            assertion_name: *const c_void,
            assertion_id: *mut IOPMAssertionID,
        ) -> IOReturn;
        fn IOPMAssertionRelease(assertion_id: IOPMAssertionID) -> IOReturn;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFStringCreateWithCString(
            alloc: *const c_void,
            c_str: *const c_char,
            encoding: u32,
        ) -> *const c_void;
        fn CFRelease(cf: *const c_void);
    }

    pub fn create_display_sleep_assertion(name: &str) -> Option<u32> {
        let Ok(c_type) = CString::new("PreventUserIdleDisplaySleep") else {
            return None;
        };
        let Ok(c_name) = CString::new(name) else {
            return None;
        };
        // SAFETY: Allocates valid CFStrings, creates an IOKit power assertion, and releases both CFStrings.
        unsafe {
            let cf_type =
                CFStringCreateWithCString(null(), c_type.as_ptr(), K_CF_STRING_ENCODING_UTF8);
            let cf_name =
                CFStringCreateWithCString(null(), c_name.as_ptr(), K_CF_STRING_ENCODING_UTF8);
            let mut id: IOPMAssertionID = 0;
            let rc = if !cf_type.is_null() && !cf_name.is_null() {
                IOPMAssertionCreateWithName(cf_type, K_IOPM_ASSERTION_LEVEL_ON, cf_name, &mut id)
            } else {
                -1
            };
            if !cf_type.is_null() {
                CFRelease(cf_type);
            }
            if !cf_name.is_null() {
                CFRelease(cf_name);
            }
            if rc == 0 && id != 0 {
                Some(id)
            } else {
                None
            }
        }
    }

    pub fn release_assertion(id: u32) {
        // SAFETY: `id` was returned by `IOPMAssertionCreateWithName`.
        unsafe {
            let _ = IOPMAssertionRelease(id);
        }
    }
}

#[derive(Default)]
struct PowerAssertionGuard {
    #[cfg(target_os = "macos")]
    display_sleep_id: Option<u32>,
    #[cfg(target_os = "macos")]
    crossdesk_snug_id: Option<u32>,
}

fn cleanup_stale_tmp_files(target_path: &Path) {
    let Some(parent) = target_path.parent().filter(|p| !p.as_os_str().is_empty()) else {
        return;
    };
    let file_name = target_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "snug-observation.json".to_string());
    let prefix = format!(".{file_name}.");
    let Ok(entries) = fs::read_dir(parent) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str.starts_with(&prefix) && name_str.ends_with(".tmp") {
            if let Err(_rm_err) = fs::remove_file(entry.path()) {}
        }
    }
}

pub struct SnugObservationWriter {
    target_path: Option<PathBuf>,
    write_lock: Mutex<()>,
    manage_power_assertion: bool,
    power_assertions: Mutex<PowerAssertionGuard>,
    last_snug_assertion_wanted: AtomicBool,
}

impl SnugObservationWriter {
    pub fn disabled() -> Self {
        Self {
            target_path: None,
            write_lock: Mutex::new(()),
            manage_power_assertion: false,
            power_assertions: Mutex::new(PowerAssertionGuard::default()),
            last_snug_assertion_wanted: AtomicBool::new(false),
        }
    }

    pub fn with_default_path() -> Self {
        Self::new(None)
    }

    pub fn new(override_path: Option<PathBuf>) -> Self {
        let explicit_override = override_path.filter(|p| !p.as_os_str().is_empty());
        let env_override = std::env::var_os("IWR_SNUG_STATE_PATH")
            .filter(|v| !v.is_empty())
            .is_some();
        let manage_power_assertion = explicit_override.is_none() && !env_override;
        let target_path = explicit_override.or_else(resolve_default_state_path);
        let stale_present = target_path.as_ref().is_some_and(|path| {
            cleanup_stale_tmp_files(path);
            if path.exists() {
                fs::read_to_string(path)
                    .ok()
                    .and_then(|raw| serde_json::from_str::<SnugObservationSnapshot>(&raw).ok())
                    .is_none_or(|snap| snap.present)
            } else {
                false
            }
        });
        let writer = Self {
            target_path,
            write_lock: Mutex::new(()),
            manage_power_assertion,
            power_assertions: Mutex::new(PowerAssertionGuard::default()),
            last_snug_assertion_wanted: AtomicBool::new(false),
        };
        if writer.target_path.as_ref().is_some_and(|p| p.exists()) {
            let _ = writer.write_cleared();
        }
        if manage_power_assertion && stale_present {
            let _ = request_snug_graceful_teardown();
        }
        writer
    }

    pub fn from_env() -> Self {
        Self::new(None)
    }

    pub fn path(&self) -> Option<&Path> {
        self.target_path.as_deref()
    }

    pub fn last_snug_assertion_wanted(&self) -> bool {
        self.last_snug_assertion_wanted.load(Ordering::Acquire)
    }

    fn sync_power_assertions(
        &self,
        has_active_desktop_session: bool,
        allow_snug_trigger: Option<bool>,
    ) {
        let hold_snug_assertion = if has_active_desktop_session {
            allow_snug_trigger
                .unwrap_or_else(|| self.manage_power_assertion && is_snug_installed())
        } else {
            false
        };
        self.last_snug_assertion_wanted
            .store(hold_snug_assertion, Ordering::Release);
        if !self.manage_power_assertion {
            return;
        }
        #[cfg(target_os = "macos")]
        {
            let mut guard = self
                .power_assertions
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if has_active_desktop_session {
                if guard.display_sleep_id.is_none() {
                    guard.display_sleep_id = macos_power::create_display_sleep_assertion(
                        "iwRemote active remote session",
                    );
                }
                if hold_snug_assertion {
                    if guard.crossdesk_snug_id.is_none() {
                        guard.crossdesk_snug_id = macos_power::create_display_sleep_assertion(
                            "CrossDesk is sharing the desktop",
                        );
                    }
                } else if let Some(id) = guard.crossdesk_snug_id.take() {
                    macos_power::release_assertion(id);
                }
            } else {
                if let Some(id) = guard.display_sleep_id.take() {
                    macos_power::release_assertion(id);
                }
                if let Some(id) = guard.crossdesk_snug_id.take() {
                    macos_power::release_assertion(id);
                }
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (
                has_active_desktop_session,
                hold_snug_assertion,
                &self.power_assertions,
            );
        }
    }

    pub fn write_snapshot(&self, snapshot: &SnugObservationSnapshot) -> io::Result<bool> {
        self.write_snapshot_with_snug_hint(snapshot, None)
    }

    pub fn write_snapshot_with_snug_hint(
        &self,
        snapshot: &SnugObservationSnapshot,
        snug_installed_hint: Option<bool>,
    ) -> io::Result<bool> {
        let Some(ref path) = self.target_path else {
            return Ok(false);
        };
        let has_desktop = snapshot_has_desktop_session(snapshot);
        let precomputed_snug = if has_desktop {
            Some(
                snug_installed_hint
                    .unwrap_or_else(|| self.manage_power_assertion && is_snug_installed()),
            )
        } else {
            Some(false)
        };
        {
            let _guard = self.write_lock.lock().unwrap_or_else(|e| e.into_inner());
            let parent = path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new("."));
            fs::create_dir_all(parent)?;

            let mut bytes = serde_json::to_vec_pretty(snapshot)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
            bytes.push(b'\n');

            let file_name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "snug-observation.json".to_string());
            let seq = SNAPSHOT_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
            let tmp_path = parent.join(format!(".{file_name}.{}.{seq}.tmp", std::process::id()));

            let write_res = (|| -> io::Result<()> {
                let mut file = fs::OpenOptions::new()
                    .write(true)
                    .create(true)
                    .truncate(true)
                    .open(&tmp_path)?;
                file.write_all(&bytes)?;
                file.sync_all()?;
                Ok(())
            })();

            if let Err(err) = write_res {
                let _ = fs::remove_file(&tmp_path);
                return Err(err);
            }

            if let Err(err) = fs::rename(&tmp_path, path) {
                let _ = fs::remove_file(&tmp_path);
                return Err(err);
            }
        }

        self.sync_power_assertions(has_desktop, precomputed_snug);

        Ok(true)
    }

    pub fn write_cleared(&self) -> io::Result<bool> {
        self.write_snapshot_with_snug_hint(&SnugObservationSnapshot::cleared(), Some(false))
    }

    pub fn remove_file(&self) -> io::Result<()> {
        self.sync_power_assertions(false, Some(false));
        let Some(ref path) = self.target_path else {
            return Ok(());
        };
        let _guard = self.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        }
    }
}

impl Drop for SnugObservationWriter {
    fn drop(&mut self) {
        self.sync_power_assertions(false, Some(false));
    }
}

pub use crate::macos_dock_guard::MacosDockAutoHideGuard;

fn resolve_default_state_path() -> Option<PathBuf> {
    if let Ok(val) = std::env::var("IWR_SNUG_STATE_PATH") {
        let trimmed = val.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed));
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Some(home) = candidate_home_dirs().into_iter().next() {
            return Some(
                home.join("Library")
                    .join("Application Support")
                    .join("iwRemote")
                    .join("snug-observation.json"),
            );
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_display(id: &str, name: &str) -> DisplayInfo {
        DisplayInfo {
            id: id.to_string(),
            name: name.to_string(),
            x: 0,
            y: 0,
            width: 1280,
            height: 720,
            scale_factor: 1.0,
            primary: false,
            is_virtual: Some(true),
            preset: None,
        }
    }

    static SNUG_ENV_LOCK: Mutex<()> = Mutex::new(());

    struct EnvVarGuard {
        key: &'static str,
        prev: Option<String>,
    }

    impl EnvVarGuard {
        fn set(key: &'static str, value: &str) -> Self {
            let prev = std::env::var(key).ok();
            std::env::set_var(key, value);
            Self { key, prev }
        }
    }

    impl Drop for EnvVarGuard {
        fn drop(&mut self) {
            match self.prev.as_deref() {
                Some(v) => std::env::set_var(self.key, v),
                None => std::env::remove_var(self.key),
            }
        }
    }

    #[test]
    fn is_snug_display_and_parse_cg_display_id_handle_expected_inputs() {
        let _lock = SNUG_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        assert!(is_snug_display(&mk_display("cg-42", "Snug")));
        assert!(is_snug_display(&mk_display("cg-9", "SNUG Virtual Display")));
        assert!(is_snug_display(&mk_display("snug-1", "External Display")));
        assert!(!is_snug_display(&mk_display("cg-1", "Built-in Display")));
        assert!(!is_snug_display(&mk_display(
            "hdmi-dummy-portrait",
            "HDMI Dummy Plug"
        )));

        assert_eq!(parse_cg_display_id("cg-42"), Some(42));
        assert_eq!(parse_cg_display_id("cg-0"), Some(0));
        assert_eq!(parse_cg_display_id("synthetic-0"), None);
        assert_eq!(parse_cg_display_id("cg-abc"), None);
        assert_eq!(parse_cg_display_id("cg-"), None);
        assert_eq!(parse_cg_display_id(""), None);

        assert!(detect_snug_companion(&[mk_display("cg-42", "Snug")]));
        assert!(detect_snug_companion_with_override(&[], true));

        let portrait = DisplayInfo {
            width: 1179,
            height: 2556,
            ..mk_display("cg-42", "手机屏 (Snug)")
        };
        let landscape = DisplayInfo {
            width: 2048,
            height: 1536,
            ..mk_display("cg-43", "平板屏 (Snug)")
        };
        let both = [landscape.clone(), portrait.clone()];
        assert_eq!(
            pick_snug_display_for_aspect(&both, 393, 852).map(|d| d.id.as_str()),
            Some("cg-42")
        );
        assert_eq!(
            pick_snug_display_for_aspect(&both, 1366, 1024).map(|d| d.id.as_str()),
            Some("cg-43")
        );
    }

    #[test]
    fn fake_snug_companion_env_override_supports_explicit_false_and_true() {
        let _lock = SNUG_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let snug_displays = [mk_display("cg-42", "Snug")];

        for false_val in ["0", "false", "FALSE", " no "] {
            let _env = EnvVarGuard::set("IWR_FAKE_SNUG_COMPANION", false_val);
            assert!(
                !detect_snug_companion_with_override(&snug_displays, false),
                "IWR_FAKE_SNUG_COMPANION={false_val:?} must explicitly return false"
            );
            assert!(
                detect_snug_companion_with_override(&[], true),
                "explicit fake_override=true must still take precedence"
            );
        }

        for true_val in ["1", "true", "TRUE"] {
            let _env = EnvVarGuard::set("IWR_FAKE_SNUG_COMPANION", true_val);
            assert!(
                detect_snug_companion_with_override(&[], false),
                "IWR_FAKE_SNUG_COMPANION={true_val:?} must explicitly return true"
            );
        }
    }

    #[test]
    fn observation_writer_round_trips_atomic_json_and_clear() {
        let dir = std::env::temp_dir().join(format!(
            "iwr-snug-bridge-test-{}-{}",
            std::process::id(),
            now_epoch_ms()
        ));
        let _ = fs::remove_dir_all(&dir);
        let state_path = dir.join("nested").join("snug-observation.json");
        let writer = SnugObservationWriter::new(Some(state_path.clone()));
        assert_eq!(writer.path(), Some(state_path.as_path()));

        let snap = SnugObservationSnapshot::build(
            true,
            Some("cg-42".to_string()),
            vec![SnugControllerSnapshot {
                session_id: "sess-1".to_string(),
                client_id: "client-abc".to_string(),
                name: "iPhone".to_string(),
                platform: Platform::Ios,
                remote_addr: "192.168.1.88:54321".to_string(),
                mode: SessionMode::Control,
                viewport: Some(ClientViewport {
                    width: 393,
                    height: 852,
                    scale_factor: 3.0,
                }),
            }],
        );
        assert!(writer.write_snapshot(&snap).expect("write snapshot"));

        let raw_json = fs::read_to_string(&state_path).expect("read written snapshot");
        let val: serde_json::Value = serde_json::from_str(&raw_json).expect("valid JSON");
        assert_eq!(val["schemaVersion"], 1);
        assert_eq!(val["present"], true);
        assert_eq!(val["hostPid"], std::process::id());
        assert_eq!(val["executableName"], "iwRemote");
        assert_eq!(
            val["bundleIds"],
            serde_json::json!(["com.iwremote.desktop", "com.iwremote.client"])
        );
        assert_eq!(val["streamedDisplay"], 42);
        assert_eq!(val["activeDisplayId"], "cg-42");
        assert_eq!(val["controllers"][0]["sessionId"], "sess-1");
        assert_eq!(val["controllers"][0]["clientId"], "client-abc");
        assert_eq!(val["controllers"][0]["platform"], "ios");
        assert_eq!(val["controllers"][0]["mode"], "control");
        assert_eq!(val["controllers"][0]["viewport"]["width"], 393);
        assert_eq!(val["controllers"][0]["viewport"]["height"], 852);
        assert_eq!(val["controllers"][0]["viewport"]["scaleFactor"], 3.0);
        assert!(val["updatedAtMs"].as_u64().unwrap_or(0) > 0);

        let parsed: SnugObservationSnapshot =
            serde_json::from_str(&raw_json).expect("deserialize snapshot");
        assert_eq!(parsed, snap);

        // Clear and verify overwrite leaves no leftover .tmp files
        assert!(writer.write_cleared().expect("write cleared"));
        let cleared_raw = fs::read_to_string(&state_path).expect("read cleared snapshot");
        let cleared: SnugObservationSnapshot =
            serde_json::from_str(&cleared_raw).expect("deserialize cleared");
        assert!(!cleared.present);
        assert_eq!(cleared.streamed_display, None);
        assert_eq!(cleared.active_display_id, None);
        assert!(cleared.controllers.is_empty());

        let has_tmp = fs::read_dir(state_path.parent().unwrap())
            .unwrap()
            .flatten()
            .any(|e| e.file_name().to_string_lossy().ends_with(".tmp"));
        assert!(!has_tmp, "atomic write must leave zero .tmp files");

        // Verify SnugObservationWriter::new cleans up stale .snug-observation.json.*.tmp files
        let stale_tmp = state_path
            .parent()
            .unwrap()
            .join(".snug-observation.json.99999.1.tmp");
        fs::write(&stale_tmp, b"partial").expect("seed stale tmp");
        assert!(stale_tmp.exists());
        let _reopened = SnugObservationWriter::new(Some(state_path.clone()));
        assert!(
            !stale_tmp.exists(),
            "SnugObservationWriter::new must remove leftover .snug-observation.json.*.tmp files"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn pick_snug_display_for_aspect_prefers_orientation_then_closest_aspect_ratio() {
        let builtin = DisplayInfo {
            width: 3024,
            height: 1964,
            primary: true,
            is_virtual: Some(false),
            ..mk_display("cg-1", "Built-in Retina Display")
        };
        let snug_phone = DisplayInfo {
            width: 1320,
            height: 2868,
            ..mk_display("cg-10", "Snug 手机屏")
        };
        let snug_ipad_landscape = DisplayInfo {
            width: 2420,
            height: 1668,
            ..mk_display("cg-11", "Snug iPad Pro")
        };
        let snug_ipad_portrait = DisplayInfo {
            width: 1668,
            height: 2420,
            ..mk_display("cg-12", "Snug iPad Pro (Portrait)")
        };

        // 1. Portrait Snug 手机屏 (1320x2868) vs landscape Snug iPad Pro (2420x1668)
        let mixed = [
            builtin.clone(),
            snug_ipad_landscape.clone(),
            snug_phone.clone(),
        ];
        assert_eq!(
            pick_snug_display_for_aspect(&mixed, 393, 852).map(|d| d.id.as_str()),
            Some("cg-10")
        );
        assert_eq!(
            pick_snug_display_for_aspect(&mixed, 1366, 1024).map(|d| d.id.as_str()),
            Some("cg-11")
        );

        // 2. Two portrait Snug displays: closest aspect ratio wins within matching orientation
        let two_portraits = [
            builtin.clone(),
            snug_ipad_portrait.clone(),
            snug_phone.clone(),
        ];
        assert_eq!(
            pick_snug_display_for_aspect(&two_portraits, 393, 852).map(|d| d.id.as_str()),
            Some("cg-10"),
            "iPhone controller (393x852) must pick 1320x2868 over 1668x2420"
        );
        assert_eq!(
            pick_snug_display_for_aspect(&two_portraits, 834, 1210).map(|d| d.id.as_str()),
            Some("cg-12"),
            "portrait iPad controller (834x1210) must pick 1668x2420 over 1320x2868"
        );

        // 3. Fallback when no Snug display matches requested orientation: closest overall wins
        let portraits_phone_first = [snug_phone, snug_ipad_portrait];
        assert_eq!(
            pick_snug_display_for_aspect(&portraits_phone_first, 1366, 1024).map(|d| d.id.as_str()),
            Some("cg-12"),
            "landscape request with only portrait Snug displays must pick closest overall aspect"
        );
    }

    #[test]
    fn parse_snug_ps_output_and_snapshot_has_desktop_session_handle_expected_cases() {
        let ps_sample = "  71214 /Users/demo/Applications/Snug.app/Contents/MacOS/Snug\n  901 /sbin/launchd\n 81234 Snug\n";
        let parsed_ps = parse_snug_ps_output(ps_sample);
        assert_eq!(
            parsed_ps,
            vec![
                (
                    71214,
                    Some(PathBuf::from("/Users/demo/Applications/Snug.app"))
                ),
                (81234, None),
            ]
        );

        let mk_ctrl = |mode: SessionMode| SnugControllerSnapshot {
            session_id: "sess-1".to_string(),
            client_id: "client-1".to_string(),
            name: "Client".to_string(),
            platform: Platform::Ios,
            remote_addr: "192.168.1.88:54321".to_string(),
            mode,
            viewport: None,
        };

        assert!(!snapshot_has_desktop_session(
            &SnugObservationSnapshot::cleared()
        ));
        assert!(!snapshot_has_desktop_session(
            &SnugObservationSnapshot::build(
                false,
                Some("cg-42".to_string()),
                vec![mk_ctrl(SessionMode::Control)],
            )
        ));
        assert!(!snapshot_has_desktop_session(
            &SnugObservationSnapshot::build(
                true,
                None,
                vec![mk_ctrl(SessionMode::File), mk_ctrl(SessionMode::Terminal)],
            )
        ));
        assert!(snapshot_has_desktop_session(
            &SnugObservationSnapshot::build(
                true,
                Some("cg-42".to_string()),
                vec![mk_ctrl(SessionMode::Control)],
            )
        ));
        assert!(snapshot_has_desktop_session(
            &SnugObservationSnapshot::build(
                true,
                Some("cg-1".to_string()),
                vec![mk_ctrl(SessionMode::File), mk_ctrl(SessionMode::View)],
            )
        ));
    }

    #[test]
    fn request_snug_graceful_teardown_respects_test_guards_and_keep_screens_ready_config() {
        assert!(snug_config_keeps_screens_ready(
            r#"{"keepScreensReady": true}"#
        ));
        assert!(!snug_config_keeps_screens_ready(
            r#"{"keepScreensReady": false}"#
        ));
        assert!(!snug_config_keeps_screens_ready("{}"));
        assert!(!snug_config_keeps_screens_ready("not-json"));

        let _lock = SNUG_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        {
            let _env = EnvVarGuard::set("IWR_FAKE_CAPTURE", "1");
            assert!(!request_snug_graceful_teardown());
        }
        {
            let _env = EnvVarGuard::set("IWR_SNUG_STATE_PATH", "/tmp/iwr-test-snug.json");
            assert!(!request_snug_graceful_teardown());
        }
    }

    #[test]
    fn pick_best_snug_display_prioritizes_device_class_over_orientation_for_ipad_and_iphone() {
        let snug_phone = DisplayInfo {
            width: 1080,
            height: 1900,
            scale_factor: 2.0,
            ..mk_display("cg-1", "Snug 手机屏")
        };
        let snug_ipad_landscape = DisplayInfo {
            width: 1952,
            height: 1346,
            scale_factor: 2.0,
            ..mk_display("cg-2", "Snug iPad Pro")
        };
        let snug_ipad_portrait = DisplayInfo {
            width: 1640,
            height: 2360,
            scale_factor: 2.0,
            ..mk_display("cg-3", "Snug iPad Air Portrait")
        };

        let phone_and_landscape_ipad = [snug_phone.clone(), snug_ipad_landscape.clone()];

        // iPad landscape (2360x1640 @ 2.0) picks Snug iPad Pro.
        assert_eq!(
            pick_best_snug_display(&phone_and_landscape_ipad, 2360, 1640, 2.0).as_deref(),
            Some("cg-2")
        );

        // iPad portrait (1640x2360 @ 2.0) STILL picks Snug iPad Pro over Snug 手机屏.
        assert_eq!(
            pick_best_snug_display(&phone_and_landscape_ipad, 1640, 2360, 2.0).as_deref(),
            Some("cg-2")
        );
        assert!(!is_snug_class_compatible(&snug_phone, 1640, 2360, 2.0));
        assert!(is_snug_class_compatible(
            &snug_ipad_landscape,
            1640,
            2360,
            2.0
        ));
        assert!(
            score_snug_display_match(&snug_ipad_landscape, 1640, 2360, 2.0) + 1.5
                < score_snug_display_match(&snug_phone, 1640, 2360, 2.0)
        );

        // When a portrait iPad virtual display also exists, portrait iPad prefers it over landscape iPad.
        let with_portrait_ipad = [snug_phone, snug_ipad_landscape, snug_ipad_portrait];
        assert_eq!(
            pick_best_snug_display(&with_portrait_ipad, 1640, 2360, 2.0).as_deref(),
            Some("cg-3")
        );

        // iPhone portrait (1179x2556 @ 3.0) picks Snug 手机屏 over Snug iPad Pro.
        assert_eq!(
            pick_best_snug_display(&with_portrait_ipad, 1179, 2556, 3.0).as_deref(),
            Some("cg-1")
        );
    }

    #[test]
    fn parse_snug_configured_screens_and_mode_settled_handle_real_snug_config() {
        let real_cfg = r#"{
  "screens" : [
    {
      "baseWidth" : 660,
      "device" : {
        "kind" : "phone",
        "model" : "Apple iPhone 16 Pro Max",
        "screen" : { "height" : 2868, "points" : 440, "width" : 1320 }
      },
      "enabled" : true,
      "id" : "phone",
      "name" : "Snug 手机屏",
      "orientation" : "portrait"
    },
    {
      "device" : {
        "kind" : "tablet",
        "model" : "Apple iPad Pro 11 英寸（M4）",
        "screen" : { "height" : 2420, "points" : 834, "width" : 1668 }
      },
      "enabled" : true,
      "id" : "e4293b5f-3832-491a-acbc-0ef049bd50ef",
      "name" : "Snug iPad Pro",
      "orientation" : "landscape"
    },
    {
      "baseWidth" : 500,
      "device" : { "kind" : "phone" },
      "enabled" : false,
      "id" : "disabled-phone",
      "name" : "Disabled Phone",
      "orientation" : "portrait"
    }
  ],
  "tabletZoomSteps" : 0,
  "zoomSteps" : 2
}"#;

        let configured = parse_snug_configured_screens(real_cfg);
        assert_eq!(
            configured,
            vec![
                SnugConfiguredScreen {
                    name: "Snug 手机屏".to_string(),
                    form_factor: SnugFormFactor::Phone,
                    orientation_landscape: Some(false),
                    base_width: Some(660.0),
                },
                SnugConfiguredScreen {
                    name: "Snug iPad Pro".to_string(),
                    form_factor: SnugFormFactor::TabletOrDesktop,
                    orientation_landscape: Some(true),
                    base_width: None,
                },
            ]
        );

        // Mode 0 (1080x1900 @ 2.0 -> 540x950 logical) is NOT settled for baseWidth 660.
        let mode0_phone = DisplayInfo {
            width: 1080,
            height: 1900,
            scale_factor: 2.0,
            ..mk_display("cg-1", "Snug 手机屏")
        };
        assert!(!is_snug_display_mode_settled(&mode0_phone, &configured));

        // Mode 2 (1320x2322 @ 2.0 -> 660x1161 logical) IS settled.
        let mode2_phone = DisplayInfo {
            width: 1320,
            height: 2322,
            scale_factor: 2.0,
            ..mk_display("cg-1", "Snug 手机屏")
        };
        assert!(is_snug_display_mode_settled(&mode2_phone, &configured));

        // Landscape rotated phone (2322x1320 @ 2.0 -> 1161x660 logical) IS settled.
        let rotated_phone = DisplayInfo {
            width: 2322,
            height: 1320,
            scale_factor: 2.0,
            ..mk_display("cg-1", "Snug 手机屏")
        };
        assert!(is_snug_display_mode_settled(&rotated_phone, &configured));

        // Snug iPad Pro (1952x1346 @ 2.0 -> 976x673 logical, base_width: None) IS settled.
        let ipad_pro = DisplayInfo {
            width: 1952,
            height: 1346,
            scale_factor: 2.0,
            ..mk_display("cg-2", "Snug iPad Pro")
        };
        assert!(is_snug_display_mode_settled(&ipad_pro, &configured));

        // Non-Snug display or empty configured list always returns settled.
        let builtin = DisplayInfo {
            width: 3024,
            height: 1964,
            scale_factor: 2.0,
            is_virtual: Some(false),
            ..mk_display("cg-3", "Built-in Retina Display")
        };
        assert!(is_snug_display_mode_settled(&builtin, &configured));
        assert!(is_snug_display_mode_settled(&mode0_phone, &[]));
    }

    #[test]
    fn load_snug_configured_screens_respects_env_overrides() {
        let _lock = SNUG_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!(
            "iwr-snug-cfg-test-{}-{}",
            std::process::id(),
            now_epoch_ms()
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        let cfg_path = dir.join("config.json");
        fs::write(
            &cfg_path,
            r#"{"screens":[{"id":"phone","name":"Snug 手机屏","baseWidth":660,"orientation":"portrait"}]}"#,
        )
        .expect("write test snug config");

        {
            let _env_cfg =
                EnvVarGuard::set("IWR_SNUG_CONFIG_PATH", cfg_path.to_string_lossy().as_ref());
            let _env_state = EnvVarGuard::set("IWR_SNUG_STATE_PATH", "/tmp/isolated-state.json");
            let loaded = load_snug_configured_screens();
            assert_eq!(loaded.len(), 1);
            assert_eq!(loaded[0].base_width, Some(660.0));
            assert_eq!(loaded[0].form_factor, SnugFormFactor::Phone);
        }

        {
            let _env_cfg = EnvVarGuard::set(
                "IWR_SNUG_CONFIG_PATH",
                dir.join("missing.json").to_string_lossy().as_ref(),
            );
            assert!(load_snug_configured_screens().is_empty());
        }

        #[cfg(target_os = "macos")]
        {
            let _env_state = EnvVarGuard::set("IWR_SNUG_STATE_PATH", "/tmp/isolated-state.json");
            assert!(load_snug_configured_screens().is_empty());
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn compute_snug_poll_plan_avoids_multi_second_stall_on_class_mismatch_and_active_snug() {
        let phone_disp = DisplayInfo {
            id: "cg-10".to_string(),
            name: "Snug 手机屏".to_string(),
            x: 0,
            y: 0,
            width: 1080,
            height: 2340,
            scale_factor: 2.0,
            primary: false,
            is_virtual: Some(true),
            preset: None,
        };
        let phone_only_cfg = vec![SnugConfiguredScreen {
            name: "Snug 手机屏".to_string(),
            form_factor: SnugFormFactor::Phone,
            orientation_landscape: Some(false),
            base_width: Some(540.0),
        }];

        // iPad connecting when Snug already has Phone display & config has no Tablet -> 0 stall.
        let plan_mismatch = compute_snug_poll_plan(&SnugPollInput {
            displays: std::slice::from_ref(&phone_disp),
            configured: &phone_only_cfg,
            target_phys_w: 2360,
            target_phys_h: 1640,
            target_scale: 2.0,
            snug_was_running: true,
        });
        assert_eq!(
            plan_mismatch,
            SnugPollPlan {
                handshake_polls: 0,
                ensure_wait_for_better: 0,
                ensure_total_polls: 0,
            }
        );

        // iPad connecting when Phone display exists & config is empty -> short 600ms cap.
        let plan_active_empty_cfg = compute_snug_poll_plan(&SnugPollInput {
            displays: std::slice::from_ref(&phone_disp),
            configured: &[],
            target_phys_w: 2360,
            target_phys_h: 1640,
            target_scale: 2.0,
            snug_was_running: true,
        });
        assert_eq!(
            plan_active_empty_cfg,
            SnugPollPlan {
                handshake_polls: 8,
                ensure_wait_for_better: 4,
                ensure_total_polls: 8,
            }
        );

        // Cold launch (no Snug display, not running yet) -> full hotplug timeout preserved.
        let plan_cold = compute_snug_poll_plan(&SnugPollInput {
            displays: &[],
            configured: &[],
            target_phys_w: 2360,
            target_phys_h: 1640,
            target_scale: 2.0,
            snug_was_running: false,
        });
        assert_eq!(
            plan_cold,
            SnugPollPlan {
                handshake_polls: 38,
                ensure_wait_for_better: 24,
                ensure_total_polls: 30,
            }
        );
    }

    #[cfg(unix)]
    #[test]
    fn bounded_subprocess_runner_kills_sleeping_command_on_timeout() {
        let mut slow_cmd = Command::new("/bin/sleep");
        slow_cmd.arg("5");
        let started = Instant::now();
        let err = run_command_with_timeout(&mut slow_cmd, Duration::from_millis(120), false)
            .expect_err("sleep 5 must time out");
        let elapsed = started.elapsed();
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
        assert!(
            elapsed < Duration::from_millis(1500),
            "bounded subprocess must terminate quickly on timeout, took {elapsed:?}"
        );

        let mut fast_cmd = Command::new("/bin/echo");
        fast_cmd.arg("snug-ok");
        let out = run_command_with_timeout(&mut fast_cmd, Duration::from_millis(2000), true)
            .expect("fast command should succeed");
        assert!(out.status.success());
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "snug-ok");
    }

    #[test]
    fn snug_observation_writer_startup_clears_stale_active_observation() {
        let dir = std::env::temp_dir().join(format!(
            "iwr-snug-stale-test-{}-{}",
            std::process::id(),
            now_epoch_ms()
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        let state_path = dir.join("snug-observation.json");

        let stale = SnugObservationSnapshot::build(
            true,
            Some("cg-42".to_string()),
            vec![SnugControllerSnapshot {
                session_id: "sess-crashed".to_string(),
                client_id: "client-1".to_string(),
                name: "iPad".to_string(),
                platform: Platform::Ios,
                remote_addr: "10.0.0.2:1234".to_string(),
                mode: SessionMode::Control,
                viewport: None,
            }],
        );
        fs::write(&state_path, serde_json::to_vec(&stale).unwrap()).expect("seed stale file");

        let _writer = SnugObservationWriter::new(Some(state_path.clone()));
        let cleared_raw = fs::read_to_string(&state_path).expect("read cleared observation");
        let cleared: SnugObservationSnapshot =
            serde_json::from_str(&cleared_raw).expect("parse cleared observation");
        assert!(!cleared.present, "startup must reset stale observation to present=false");
        assert!(cleared.controllers.is_empty());

        let _ = fs::remove_dir_all(&dir);
    }
}
