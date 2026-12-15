use std::env;
use std::fs;
use std::path::{Path, PathBuf};

fn collect_files(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) {
    println!("cargo:rerun-if-changed={}", dir.display());
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    paths.sort();

    for path in paths {
        println!("cargo:rerun-if-changed={}", path.display());
        if path.is_dir() {
            collect_files(root, &path, out);
        } else if path.is_file() {
            if let Ok(rel) = path.strip_prefix(root) {
                let web_path = format!(
                    "/{}",
                    rel.components()
                        .map(|c| c.as_os_str().to_string_lossy().into_owned())
                        .collect::<Vec<_>>()
                        .join("/")
                );
                out.push((web_path, path));
            }
        }
    }
}

fn mime_for_path(path: &str) -> &'static str {
    let lower = path.to_ascii_lowercase();
    if lower.ends_with(".html") || lower.ends_with(".htm") {
        "text/html; charset=utf-8"
    } else if lower.ends_with(".js") || lower.ends_with(".mjs") {
        "text/javascript; charset=utf-8"
    } else if lower.ends_with(".css") {
        "text/css; charset=utf-8"
    } else if lower.ends_with(".svg") {
        "image/svg+xml"
    } else if lower.ends_with(".png") {
        "image/png"
    } else if lower.ends_with(".jpg") || lower.ends_with(".jpeg") {
        "image/jpeg"
    } else if lower.ends_with(".webp") {
        "image/webp"
    } else if lower.ends_with(".ico") {
        "image/x-icon"
    } else if lower.ends_with(".woff2") {
        "font/woff2"
    } else if lower.ends_with(".woff") {
        "font/woff"
    } else if lower.ends_with(".json") || lower.ends_with(".map") {
        "application/json; charset=utf-8"
    } else if lower.ends_with(".wasm") {
        "application/wasm"
    } else {
        "application/octet-stream"
    }
}

fn normalize_include_path(p: &Path) -> String {
    let abs = p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    let raw = abs.to_string_lossy();
    let stripped = if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        raw.into_owned()
    };
    stripped.replace('\\', "/")
}

fn find_webview2_loader_dll(out_dir: &Path) -> Option<PathBuf> {
    let arch_subdir = match env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default().as_str() {
        "x86_64" => "x64",
        "x86" => "x86",
        "aarch64" => "arm64",
        _ => return None,
    };

    // 1. Check sibling build output dir: target/<profile>/build/webview2-com-sys-*/out/<arch>/WebView2Loader.dll
    if let Some(build_root) = out_dir.parent().and_then(Path::parent) {
        if let Ok(entries) = fs::read_dir(build_root) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.starts_with("webview2-com-sys-") {
                    let candidate = entry
                        .path()
                        .join("out")
                        .join(arch_subdir)
                        .join("WebView2Loader.dll");
                    if candidate.is_file() {
                        return Some(candidate);
                    }
                }
            }
        }
    }

    // 2. Fallback: check CARGO_HOME / USERPROFILE/.cargo / HOME/.cargo registry
    let mut candidate_cargo_homes = Vec::new();
    if let Ok(ch) = env::var("CARGO_HOME") {
        if !ch.trim().is_empty() {
            candidate_cargo_homes.push(PathBuf::from(ch));
        }
    }
    if let Ok(up) = env::var("USERPROFILE") {
        if !up.trim().is_empty() {
            candidate_cargo_homes.push(PathBuf::from(up).join(".cargo"));
        }
    }
    if let Ok(home) = env::var("HOME") {
        if !home.trim().is_empty() {
            candidate_cargo_homes.push(PathBuf::from(home).join(".cargo"));
        }
    }
    for ch in candidate_cargo_homes {
        let reg_src = ch.join("registry").join("src");
        if let Ok(indices) = fs::read_dir(reg_src) {
            for idx in indices.flatten() {
                if let Ok(crates) = fs::read_dir(idx.path()) {
                    for krate in crates.flatten() {
                        let name = krate.file_name().to_string_lossy().into_owned();
                        if name.starts_with("webview2-com-sys-") {
                            let candidate = krate.path().join(arch_subdir).join("WebView2Loader.dll");
                            if candidate.is_file() {
                                return Some(candidate);
                            }
                        }
                    }
                }
            }
        }
    }

    None
}

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let dist_dir = manifest_dir.join("../../apps/web/dist");
    println!("cargo:rerun-if-changed={}", dist_dir.display());

    let mut files = Vec::new();
    if dist_dir.is_dir() {
        collect_files(&dist_dir, &dist_dir, &mut files);
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));

    let has_index = files.iter().any(|(web_path, _)| web_path == "/index.html");
    let profile = env::var("PROFILE").unwrap_or_default();
    if !has_index && profile == "release" {
        panic!(
            "apps/web/dist/index.html is missing at {}. Run `pnpm --filter @iwr/web build` before building iwr-desktop in release mode.",
            dist_dir.display()
        );
    }

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let dest_path = out_dir.join("embedded_assets.rs");

    let mut code = String::from(
        "pub fn get_embedded_asset(path: &str) -> Option<(&'static str, &'static [u8])> {\n    match path {\n",
    );

    if has_index {
        for (web_path, disk_path) in &files {
            let mime = mime_for_path(web_path);
            let inc_path = normalize_include_path(disk_path);
            code.push_str(&format!(
                "        {web_path:?} => Some(({mime:?}, include_bytes!({inc_path:?}))),\n"
            ));
        }
    } else {
        code.push_str(
            "        \"/index.html\" => Some((\"text/html; charset=utf-8\", b\"<!doctype html><html><body><div id=\\\"root\\\"></div></body></html>\")),\n",
        );
    }

    code.push_str("        _ => None,\n    }\n}\n");
    fs::write(&dest_path, code).expect("failed to write embedded_assets.rs");

    // On windows-gnu, embed WebView2Loader.dll bytes so iwRemote.exe needs zero external DLLs.
    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    let loader_rs = out_dir.join("webview2_loader.rs");
    if target_os == "windows" && target_env == "gnu" {
        if let Some(dll_path) = find_webview2_loader_dll(&out_dir) {
            let inc = normalize_include_path(&dll_path);
            fs::write(
                &loader_rs,
                format!("pub const WEBVIEW2_LOADER_DLL: &[u8] = include_bytes!({inc:?});\n"),
            )
            .expect("failed to write webview2_loader.rs");
        } else if profile == "release" {
            panic!("WebView2Loader.dll could not be located for windows-gnu release build");
        } else {
            fs::write(&loader_rs, "pub const WEBVIEW2_LOADER_DLL: &[u8] = &[];\n")
                .expect("failed to write fallback webview2_loader.rs");
        }
    } else {
        fs::write(&loader_rs, "pub const WEBVIEW2_LOADER_DLL: &[u8] = &[];\n")
            .expect("failed to write stub webview2_loader.rs");
    }

    if target_os == "windows" {
        embed_windows_blinky_icon(&out_dir, &target_env);
    }
}

fn sdf_box(px: f32, py: f32, cx: f32, cy: f32, hw: f32, hh: f32, r: f32) -> f32 {
    let qx = (px - cx).abs() - (hw - r);
    let qy = (py - cy).abs() - (hh - r);
    let ox = qx.max(0.0);
    let oy = qy.max(0.0);
    (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - r
}

fn sdf_seg(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let vx = bx - ax;
    let vy = by - ay;
    let wx = px - ax;
    let wy = py - ay;
    let len_sq = vx * vx + vy * vy;
    let t = if len_sq <= f32::EPSILON {
        0.0
    } else {
        ((wx * vx + wy * vy) / len_sq).clamp(0.0, 1.0)
    };
    let dx = px - (ax + t * vx);
    let dy = py - (ay + t * vy);
    (dx * dx + dy * dy).sqrt()
}

fn blend_px(dst: &mut [f32; 4], sr: f32, sg: f32, sb: f32, sa: f32) {
    let sa = sa.clamp(0.0, 1.0);
    if sa <= 0.0001 {
        return;
    }
    let out_a = sa + dst[3] * (1.0 - sa);
    if out_a <= 0.0001 {
        return;
    }
    dst[0] = (sr * sa + dst[0] * dst[3] * (1.0 - sa)) / out_a;
    dst[1] = (sg * sa + dst[1] * dst[3] * (1.0 - sa)) / out_a;
    dst[2] = (sb * sa + dst[2] * dst[3] * (1.0 - sa)) / out_a;
    dst[3] = out_a;
}

fn build_blinky_ico_dib(size: usize) -> Vec<u8> {
    let s = size as f32;
    let inv = 1.0 / s;
    let mask_stride = size.div_ceil(32) * 4;
    let image_bytes = size * size * 4;
    let mask_bytes = mask_stride * size;
    let mut dib = Vec::with_capacity(40 + image_bytes + mask_bytes);

    // BITMAPINFOHEADER (40 bytes), biHeight = 2 * size for XOR + AND masks
    dib.extend_from_slice(&40u32.to_le_bytes());
    dib.extend_from_slice(&(size as i32).to_le_bytes());
    dib.extend_from_slice(&((size * 2) as i32).to_le_bytes());
    dib.extend_from_slice(&1u16.to_le_bytes());
    dib.extend_from_slice(&32u16.to_le_bytes());
    dib.extend_from_slice(&0u32.to_le_bytes());
    dib.extend_from_slice(&((image_bytes + mask_bytes) as u32).to_le_bytes());
    dib.extend_from_slice(&0i32.to_le_bytes());
    dib.extend_from_slice(&0i32.to_le_bytes());
    dib.extend_from_slice(&0u32.to_le_bytes());
    dib.extend_from_slice(&0u32.to_le_bytes());

    // Bottom-up BGRA pixels
    for y in (0..size).rev() {
        for x in 0..size {
            let nx = (x as f32 + 0.5) * inv;
            let ny = (y as f32 + 0.5) * inv;
            let mut acc = [0.0f32; 4];

            let sq_d = sdf_box(nx, ny, 0.5, 0.5, 0.46, 0.46, 0.22) * s;
            let sq_a = (0.5 - sq_d).clamp(0.0, 1.0);
            if sq_a > 0.001 {
                let border = if sq_d > -1.3 && sq_d < 0.0 {
                    0.12 * ((1.3 + sq_d) / 1.3).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                blend_px(
                    &mut acc,
                    250.0 * (1.0 - border) + 24.0 * border,
                    250.0 * (1.0 - border) + 24.0 * border,
                    249.0 * (1.0 - border) + 27.0 * border,
                    sq_a,
                );
            }
            let stem_d = (sdf_seg(nx, ny, 0.50, 0.22, 0.50, 0.39) - 0.024) * s;
            blend_px(&mut acc, 24.0, 24.0, 27.0, (0.5 - stem_d).clamp(0.0, 1.0));

            let body_d = sdf_box(nx, ny, 0.50, 0.60, 0.31, 0.22, 0.19) * s;
            blend_px(&mut acc, 24.0, 24.0, 27.0, (0.5 - body_d).clamp(0.0, 1.0));

            let le = sdf_box(nx, ny, 0.39, 0.59, 0.046, 0.095, 0.046) * s;
            let re = sdf_box(nx, ny, 0.61, 0.59, 0.046, 0.095, 0.046) * s;
            blend_px(&mut acc, 250.0, 250.0, 249.0, (0.5 - le.min(re)).clamp(0.0, 1.0));

            let orb_d = (((nx - 0.50).powi(2) + (ny - 0.19).powi(2)).sqrt() - 0.068) * s;
            blend_px(&mut acc, 16.0, 185.0, 129.0, (0.5 - orb_d).clamp(0.0, 1.0));

            dib.push(acc[2].round().clamp(0.0, 255.0) as u8);
            dib.push(acc[1].round().clamp(0.0, 255.0) as u8);
            dib.push(acc[0].round().clamp(0.0, 255.0) as u8);
            dib.push((acc[3] * 255.0).round().clamp(0.0, 255.0) as u8);
        }
    }

    // AND mask (all 0 since 32-bpp alpha channel controls transparency)
    dib.resize(40 + image_bytes + mask_bytes, 0);
    dib
}

fn build_blinky_ico_bytes() -> Vec<u8> {
    let sizes = [32usize, 64usize];
    let frames: Vec<(usize, Vec<u8>)> = sizes
        .iter()
        .map(|&sz| (sz, build_blinky_ico_dib(sz)))
        .collect();
    let mut ico = Vec::new();
    // ICONDIR header (6 bytes)
    ico.extend_from_slice(&0u16.to_le_bytes());
    ico.extend_from_slice(&1u16.to_le_bytes());
    ico.extend_from_slice(&(frames.len() as u16).to_le_bytes());

    let mut offset = 6u32 + (frames.len() as u32) * 16;
    for (sz, data) in &frames {
        ico.push(*sz as u8);
        ico.push(*sz as u8);
        ico.push(0);
        ico.push(0);
        ico.extend_from_slice(&1u16.to_le_bytes());
        ico.extend_from_slice(&32u16.to_le_bytes());
        ico.extend_from_slice(&(data.len() as u32).to_le_bytes());
        ico.extend_from_slice(&offset.to_le_bytes());
        offset += data.len() as u32;
    }
    for (_, data) in &frames {
        ico.extend_from_slice(data);
    }
    ico
}

fn parse_sdk_version_tuple(name: &str) -> Option<Vec<u64>> {
    if name.is_empty() {
        return None;
    }
    name.split('.')
        .map(|part| {
            if part.is_empty() {
                None
            } else {
                part.parse::<u64>().ok()
            }
        })
        .collect()
}

fn push_sdk_bin_version_candidates(bin_dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(bin_dir) else {
        return;
    };
    let mut version_dirs: Vec<(Vec<u64>, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            if !path.is_dir() {
                return None;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            let ver = parse_sdk_version_tuple(&name)?;
            Some((ver, path))
        })
        .collect();
    version_dirs.sort_by(|a, b| b.0.cmp(&a.0));
    for (_, ver_dir) in version_dirs {
        out.push(ver_dir.join("x64").join("rc.exe"));
        out.push(ver_dir.join("x86").join("rc.exe"));
    }
}

fn find_msvc_rc_candidates() -> Vec<PathBuf> {
    let mut candidates = vec![PathBuf::from("rc.exe")];

    if let Ok(sdk_dir) = env::var("WindowsSdkDir") {
        let trimmed_dir = sdk_dir.trim();
        if !trimmed_dir.is_empty() {
            let sdk_bin = PathBuf::from(trimmed_dir).join("bin");
            if let Ok(sdk_ver) = env::var("WindowsSdkVersion") {
                let ver = sdk_ver.trim().trim_end_matches(['\\', '/']);
                if !ver.is_empty() {
                    let ver_dir = sdk_bin.join(ver);
                    candidates.push(ver_dir.join("x64").join("rc.exe"));
                    candidates.push(ver_dir.join("x86").join("rc.exe"));
                }
            }
            push_sdk_bin_version_candidates(&sdk_bin, &mut candidates);
        }
    }

    let mut program_files_roots = Vec::new();
    if let Ok(pf86) = env::var("ProgramFiles(x86)") {
        let trimmed = pf86.trim();
        if !trimmed.is_empty() {
            program_files_roots.push(PathBuf::from(trimmed));
        }
    }
    let default_pf86 = PathBuf::from(r"C:\Program Files (x86)");
    if !program_files_roots.iter().any(|p| p == &default_pf86) {
        program_files_roots.push(default_pf86);
    }

    for root in program_files_roots {
        let kits_bin = root.join("Windows Kits").join("10").join("bin");
        push_sdk_bin_version_candidates(&kits_bin, &mut candidates);
    }

    let mut deduped = Vec::with_capacity(candidates.len());
    for candidate in candidates {
        if !deduped.contains(&candidate) {
            deduped.push(candidate);
        }
    }
    deduped
}

fn embed_windows_blinky_icon(out_dir: &Path, target_env: &str) {
    let ico_path = out_dir.join("blinky.ico");
    let rc_path = out_dir.join("blinky.rc");
    if fs::write(&ico_path, build_blinky_ico_bytes()).is_err() {
        return;
    }
    if fs::write(&rc_path, "1 ICON \"blinky.ico\"\n").is_err() {
        return;
    }

    if target_env == "gnu" {
        let obj_path = out_dir.join("blinky_res.o");
        for tool in ["windres", "x86_64-w64-mingw32-windres"] {
            let status = std::process::Command::new(tool)
                .current_dir(out_dir)
                .args(["-O", "coff", "-i", "blinky.rc", "-o", "blinky_res.o"])
                .status();
            if status.is_ok_and(|s| s.success()) && obj_path.is_file() {
                println!("cargo:rustc-link-arg-bins={}", obj_path.display());
                return;
            }
        }
    } else if target_env == "msvc" {
        let res_path = out_dir.join("blinky.res");
        for rc_tool in find_msvc_rc_candidates() {
            if rc_tool.components().count() > 1 && !rc_tool.is_file() {
                continue;
            }
            let status = std::process::Command::new(&rc_tool)
                .current_dir(out_dir)
                .args(["/nologo", "/fo", "blinky.res", "blinky.rc"])
                .status();
            if status.is_ok_and(|s| s.success()) && res_path.is_file() {
                println!("cargo:rustc-link-arg-bins={}", res_path.display());
                return;
            }
        }
    }
}
