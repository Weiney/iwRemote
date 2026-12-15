use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallOutcome {
    pub installed_path: PathBuf,
    pub relaunched: bool,
}

pub fn macos_app_bundle_from_exe(exe_path: &Path) -> Option<PathBuf> {
    let macos_dir = exe_path.parent()?;
    if macos_dir.file_name()?.to_str()? != "MacOS" { return None; }
    let contents_dir = macos_dir.parent()?;
    if contents_dir.file_name()?.to_str()? != "Contents" { return None; }
    let app_dir = contents_dir.parent()?;
    app_dir.extension()?.to_str()?.eq_ignore_ascii_case("app").then(|| app_dir.to_path_buf())
}

pub fn stage_dir_for_version(data_dir: &Path, normalized_version: &str) -> Result<PathBuf, String> {
    let valid = !normalized_version.is_empty()
        && !normalized_version.contains("..")
        && normalized_version.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'));
    if !valid {
        return Err(format!("unsafe update version directory '{normalized_version}'"));
    }
    Ok(data_dir.join("updates").join(normalized_version))
}

pub fn backup_path_for(target: &Path) -> PathBuf {
    let mut os = target.as_os_str().to_os_string();
    os.push(".old");
    PathBuf::from(os)
}

pub fn cleanup_stale_update_backups() {
    if let Ok(exe) = std::env::current_exe() {
        cleanup_stale_update_backups_for(&exe);
    }
}

pub fn cleanup_stale_update_backups_for(exe_path: &Path) {
    remove_best_effort(&backup_path_for(exe_path));
    if let Some(bundle) = macos_app_bundle_from_exe(exe_path) {
        remove_best_effort(&backup_path_for(&bundle));
    }
}

pub fn remove_best_effort(path: &Path) {
    let res = if path.is_dir() { fs::remove_dir_all(path) } else { fs::remove_file(path) };
    if let Err(err) = res {
        if err.kind() != std::io::ErrorKind::NotFound {
            eprintln!("[iwr-updater] cleanup {}: {err}", path.display());
        }
    }
}

fn is_app_bundle_path(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("app"))
}

pub fn install_staged_update(staged_asset: &Path, relaunch: bool) -> Result<InstallOutcome, String> {
    let current_exe = std::env::current_exe()
        .map_err(|e| format!("failed resolving current executable path: {e}"))?;
    install_staged_update_to(staged_asset, &current_exe, relaunch)
}

pub fn install_staged_update_to(staged_asset: &Path, target_path: &Path, relaunch: bool) -> Result<InstallOutcome, String> {
    let asset_name = staged_asset.file_name().and_then(|n| n.to_str())
        .ok_or_else(|| format!("invalid staged asset path {}", staged_asset.display()))?;
    if asset_name.ends_with(".app.zip") {
        return install_macos_app_zip(staged_asset, target_path, relaunch);
    }
    let target_exe = if target_path.is_dir() && !is_app_bundle_path(target_path) {
        let name = if asset_name.ends_with(".exe") || cfg!(windows) { "iwRemote.exe" } else { "iwRemote" };
        target_path.join(name)
    } else {
        target_path.to_path_buf()
    };
    swap_binary_file(staged_asset, &target_exe, relaunch)
}

fn install_macos_app_zip(staged_zip: &Path, target_path: &Path, relaunch: bool) -> Result<InstallOutcome, String> {
    let stage_parent = staged_zip.parent().ok_or_else(|| "staged zip missing parent directory".to_string())?;
    let unpack_dir = stage_parent.join("unpacked");
    remove_best_effort(&unpack_dir);
    fs::create_dir_all(&unpack_dir).map_err(|e| format!("failed creating {}: {e}", unpack_dir.display()))?;
    if let Err(e) = run_checked_tool("/usr/bin/ditto", &["-x", "-k"], &[staged_zip, &unpack_dir]) {
        remove_best_effort(&unpack_dir);
        remove_best_effort(staged_zip);
        return Err(format!("ditto unpack failed: {e}"));
    }
    let staged_app = match find_unpacked_app(&unpack_dir) {
        Ok(app) => app,
        Err(e) => {
            remove_best_effort(&unpack_dir);
            remove_best_effort(staged_zip);
            return Err(e);
        }
    };
    if let Err(e) = run_checked_tool("/usr/bin/codesign", &["--verify", "--deep", "--strict"], &[&staged_app]) {
        remove_best_effort(&unpack_dir);
        remove_best_effort(staged_zip);
        return Err(format!("macOS codesign verification failed: {e}"));
    }
    if !is_app_bundle_path(target_path) && macos_app_bundle_from_exe(target_path).is_none() && !target_path.is_dir() {
        let res = swap_binary_file(&staged_app.join("Contents/MacOS/iwRemote"), target_path, relaunch);
        remove_best_effort(&unpack_dir);
        remove_best_effort(staged_zip);
        return res;
    }
    let app_name = staged_app.file_name().ok_or_else(|| "invalid unpacked .app name".to_string())?;
    let target_bundle = if is_app_bundle_path(target_path) {
        target_path.to_path_buf()
    } else if let Some(bundle) = macos_app_bundle_from_exe(target_path) {
        bundle
    } else {
        target_path.join(app_name)
    };
    let sibling_new = prepare_sibling_path(&target_bundle)?;
    if fs::rename(&staged_app, &sibling_new).is_err() {
        run_checked_tool("/usr/bin/ditto", &[], &[&staged_app, &sibling_new])
            .map_err(|e| format!("failed staging app bundle into {}: {e}", sibling_new.display()))?;
    }
    let swap_res = atomic_swap_with_backup(&sibling_new, &target_bundle);
    remove_best_effort(&unpack_dir);
    swap_res?;
    remove_best_effort(staged_zip);
    if relaunch {
        spawn_detached_app_bundle(&target_bundle)?;
    }
    Ok(InstallOutcome { installed_path: target_bundle, relaunched: relaunch })
}

fn find_unpacked_app(unpack_dir: &Path) -> Result<PathBuf, String> {
    let entries = fs::read_dir(unpack_dir).map_err(|e| format!("failed reading {}: {e}", unpack_dir.display()))?;
    for entry in entries.flatten() {
        let p = entry.path();
        if is_app_bundle_path(&p) && p.join("Contents/Info.plist").is_file() {
            return Ok(p);
        }
    }
    Err("unpacked archive does not contain a valid macOS .app bundle".to_string())
}

fn run_checked_tool(tool: &str, flags: &[&str], paths: &[&Path]) -> Result<(), String> {
    let mut cmd = Command::new(tool);
    cmd.args(flags);
    for p in paths { cmd.arg(p); }
    let out = cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).output()
        .map_err(|e| format!("failed executing {tool}: {e}"))?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    Ok(())
}

fn prepare_sibling_path(target: &Path) -> Result<PathBuf, String> {
    let parent = target.parent().ok_or_else(|| format!("target {} has no parent", target.display()))?;
    fs::create_dir_all(parent).map_err(|e| format!("failed creating {}: {e}", parent.display()))?;
    let leaf = target.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "iwRemote".to_string());
    let sibling = parent.join(format!(".{leaf}.new"));
    remove_best_effort(&sibling);
    Ok(sibling)
}

fn atomic_swap_with_backup(sibling_new: &Path, target: &Path) -> Result<(), String> {
    let backup = backup_path_for(target);
    remove_best_effort(&backup);
    let had_existing = target.exists();
    if had_existing {
        fs::rename(target, &backup).map_err(|e| {
            remove_best_effort(sibling_new);
            format!("failed moving {} to backup: {e}", target.display())
        })?;
    }
    if let Err(err) = fs::rename(sibling_new, target) {
        if had_existing {
            if let Err(rb_err) = fs::rename(&backup, target) {
                eprintln!("[iwr-updater] rollback {}: {rb_err}", target.display());
            }
        }
        remove_best_effort(sibling_new);
        return Err(format!("failed swapping updated artifact into {}: {err}", target.display()));
    }
    remove_best_effort(&backup);
    Ok(())
}

fn swap_binary_file(staged_bin: &Path, target_exe: &Path, relaunch: bool) -> Result<InstallOutcome, String> {
    let sibling_new = prepare_sibling_path(target_exe)?;
    fs::copy(staged_bin, &sibling_new)
        .map_err(|e| format!("failed staging new binary into {}: {e}", sibling_new.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&sibling_new, fs::Permissions::from_mode(0o755)).map_err(|e| {
            remove_best_effort(&sibling_new);
            format!("failed setting executable permissions on {}: {e}", sibling_new.display())
        })?;
    }
    atomic_swap_with_backup(&sibling_new, target_exe)?;
    remove_best_effort(staged_bin);
    if relaunch {
        spawn_detached_binary(target_exe)?;
    }
    Ok(InstallOutcome { installed_path: target_exe.to_path_buf(), relaunched: relaunch })
}

fn spawn_detached_app_bundle(bundle: &Path) -> Result<(), String> {
    Command::new("/usr/bin/open")
        .arg("-n").arg(bundle).args(["--args", "--after-update"])
        .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())
        .spawn().map(|_| ()).map_err(|e| format!("failed relaunching {}: {e}", bundle.display()))
}

fn spawn_detached_binary(exe: &Path) -> Result<(), String> {
    let mut cmd = Command::new(exe);
    cmd.arg("--after-update").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(windows)]
    { std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0000_0008 | 0x0000_0200); }
    cmd.spawn().map(|_| ()).map_err(|e| format!("failed relaunching {}: {e}", exe.display()))
}
