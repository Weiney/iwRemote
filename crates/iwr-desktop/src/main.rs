#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(any(target_os = "macos", test))]
pub mod asset_server;
pub mod autostart;
pub mod dpapi;
pub mod ipc;
pub mod local_auth;
pub mod macos_perm_helper;
#[cfg(target_os = "macos")]
mod macos_control_bar;
#[cfg(target_os = "macos")]
pub mod macos_tray_panel;
#[cfg(all(test, target_os = "macos"))]
mod macos_tray_panel_tests;
pub mod shortcut_grab;
pub mod shutdown;
pub mod single_instance;
pub mod store;
pub mod tray;
pub mod updater;
pub mod updater_http;
pub mod updater_install;
pub mod updater_verify;
#[cfg(test)]
mod updater_tests;
pub mod win_service;
pub mod windows;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use iwr_host::{start_blind_relay_server, RelayConfig, DEFAULT_RELAY_PORT};
use iwr_protocol::{parse_connect_link, ConnectLinkData, DEFAULT_DISCOVERY_PORT};
use serde::Serialize;

use crate::ipc::{IpcRouter, IpcRouterConfig};
use crate::single_instance::{SingleInstanceAcquire, SingleInstanceGuard};
use crate::store::{default_data_dir, default_download_dir, write_atomic_bytes};

#[derive(Clone, Default)]
pub struct CliOptions {
    pub headless_host: bool,
    pub relay: bool,
    pub relay_token: Option<String>,
    pub start_minimized: bool,
    pub port: Option<u16>,
    pub data_dir: Option<PathBuf>,
    pub status_file: Option<PathBuf>,
    pub download_dir: Option<PathBuf>,
    pub fake_vdd: bool,
    pub fake_windows: bool,
    pub fake_capture: bool,
    pub fake_input_log: Option<PathBuf>,
    pub auto_accept: bool,
    pub raw_deep_link: Option<String>,
    pub initial_deep_link: Option<ConnectLinkData>,
    pub show_help: bool,
    pub show_version: bool,
}

impl std::fmt::Debug for CliOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CliOptions")
            .field("headless_host", &self.headless_host)
            .field("relay", &self.relay)
            .field("has_relay_token", &self.relay_token.is_some())
            .field("port", &self.port)
            .finish_non_exhaustive()
    }
}

fn env_flag(name: &str) -> bool {
    std::env::var(name)
        .map(|v| matches!(v.trim(), "1" | "true" | "TRUE" | "yes" | "YES"))
        .unwrap_or(false)
}

fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var(name)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

impl CliOptions {
    pub fn parse_from<I, S>(args: I) -> Result<Self, String>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut opts = Self {
            fake_vdd: env_flag("IWR_FAKE_VDD"),
            fake_windows: env_flag("IWR_FAKE_WINDOWS"),
            fake_capture: env_flag("IWR_FAKE_CAPTURE"),
            fake_input_log: env_path("IWR_FAKE_INPUT_LOG"),
            auto_accept: env_flag("IWR_AUTO_ACCEPT"),
            download_dir: env_path("IWR_DOWNLOAD_DIR"),
            ..Default::default()
        };

        let items: Vec<String> = args.into_iter().map(|s| s.as_ref().to_string()).collect();
        let mut i = 0;

        let next_val = |idx: &mut usize, flag: &str, inline: Option<&str>| -> Result<String, String> {
            if let Some(v) = inline {
                return Ok(v.to_string());
            }
            *idx += 1;
            items
                .get(*idx)
                .cloned()
                .ok_or_else(|| format!("missing value for {flag}"))
        };

        while i < items.len() {
            let raw = items[i].as_str();
            let (flag, inline_val) = match raw.split_once('=') {
                Some((k, v)) if k.starts_with('-') => (k, Some(v)),
                _ => (raw, None),
            };

            match flag {
                "-h" | "--help" => opts.show_help = true,
                "-V" | "--version" => opts.show_version = true,
                "--headless-host" => opts.headless_host = true,
                "--relay" => opts.relay = true,
                "--relay-token" => {
                    let val = next_val(&mut i, "--relay-token", inline_val)?;
                    let trimmed = val.trim();
                    if trimmed.is_empty() {
                        return Err("empty --relay-token value".to_string());
                    }
                    opts.relay_token = Some(trimmed.to_string());
                }
                "--autostart" | "--minimized" => opts.start_minimized = true,
                "--after-update" => {}
                "--fake-vdd" => opts.fake_vdd = true,
                "--fake-windows" => opts.fake_windows = true,
                "--fake-capture" => opts.fake_capture = true,
                "--auto-accept" => opts.auto_accept = true,
                "--port" => {
                    let val = next_val(&mut i, "--port", inline_val)?;
                    let port: u16 = val
                        .parse()
                        .map_err(|_| format!("invalid --port value '{val}'"))?;
                    opts.port = Some(port);
                }
                "--data-dir" => {
                    let val = next_val(&mut i, "--data-dir", inline_val)?;
                    opts.data_dir = Some(PathBuf::from(val));
                }
                "--status-file" => {
                    let val = next_val(&mut i, "--status-file", inline_val)?;
                    opts.status_file = Some(PathBuf::from(val));
                }
                "--download-dir" => {
                    let val = next_val(&mut i, "--download-dir", inline_val)?;
                    opts.download_dir = Some(PathBuf::from(val));
                }
                "--fake-input-log" => {
                    let val = next_val(&mut i, "--fake-input-log", inline_val)?;
                    opts.fake_input_log = Some(PathBuf::from(val));
                }
                other if !other.starts_with('-') => {
                    if let Some(parsed) = parse_connect_link(other) {
                        opts.raw_deep_link = Some(other.to_string());
                        opts.initial_deep_link = Some(parsed);
                    }
                }
                _ => {}
            }
            i += 1;
        }

        Ok(opts)
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct HeadlessStatusPayload {
    port: u16,
    fingerprint: String,
    temp_password: String,
    addrs: Vec<String>,
}

fn attach_parent_console_if_cli() {
    #[cfg(target_os = "windows")]
    unsafe {
        use windows_sys::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

fn enable_per_monitor_dpi_awareness() {
    #[cfg(target_os = "windows")]
    unsafe {
        use windows_sys::Win32::UI::HiDpi::{
            SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT,
        };
        const PER_MONITOR_AWARE_V2: DPI_AWARENESS_CONTEXT = (-4isize) as DPI_AWARENESS_CONTEXT;
        let _ = SetProcessDpiAwarenessContext(PER_MONITOR_AWARE_V2);
    }
}

fn write_status_file(status_path: &std::path::Path, router: &IpcRouter) -> Result<(), String> {
    let listen = router.listen_status();
    let payload = HeadlessStatusPayload {
        port: listen.port,
        fingerprint: listen.fingerprint,
        temp_password: router.temp_password(),
        addrs: listen.addrs,
    };
    let mut bytes = serde_json::to_vec_pretty(&payload)
        .map_err(|e| format!("failed serializing status file: {e}"))?;
    bytes.push(b'\n');
    write_atomic_bytes(status_path, &bytes)
        .map_err(|e| format!("failed writing status file {}: {e}", status_path.display()))
}

fn print_help() {
    println!(
        "iwRemote v{} — Serverless Direct P2P Remote Desktop\n\n\
         Usage:\n  \
           iwRemote [--autostart | --minimized] [iwr://connect?...]\n  \
           iwRemote --headless-host [--port <u16>] [--data-dir <path>] [--status-file <path>]\n  \
           iwRemote --relay [--port <u16>] [--relay-token <token>]",
        env!("CARGO_PKG_VERSION")
    );
}

async fn wait_for_termination_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut sigterm = signal(SignalKind::terminate()).ok();
        let mut sigint = signal(SignalKind::interrupt()).ok();
        let mut sighup = signal(SignalKind::hangup()).ok();
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = async {
                if let Some(ref mut s) = sigterm {
                    let _ = s.recv().await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {}
            _ = async {
                if let Some(ref mut s) = sigint {
                    let _ = s.recv().await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {}
            _ = async {
                if let Some(ref mut s) = sighup {
                    let _ = s.recv().await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

fn parse_winlogon_worker_arg(args: &[String]) -> Result<Option<u32>, String> {
    let mut i = 0usize;
    while i < args.len() {
        let raw = args[i].as_str();
        if raw == "--winlogon-worker" {
            let val = args
                .get(i + 1)
                .ok_or_else(|| "missing value for --winlogon-worker".to_string())?;
            let sid: u32 = val
                .parse()
                .map_err(|_| format!("invalid --winlogon-worker session id '{val}'"))?;
            return Ok(Some(sid));
        }
        if let Some(val) = raw.strip_prefix("--winlogon-worker=") {
            let sid: u32 = val
                .parse()
                .map_err(|_| format!("invalid --winlogon-worker session id '{val}'"))?;
            return Ok(Some(sid));
        }
        i += 1;
    }
    Ok(None)
}

fn main() -> ExitCode {
    shutdown::install_panic_hook();
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    if raw_args.iter().any(|a| a == "--service-run") {
        let code = win_service::run_service_dispatcher();
        return if code == 0 {
            ExitCode::SUCCESS
        } else {
            ExitCode::from(code as u8)
        };
    }
    if raw_args.iter().any(|a| a == "--install-service") {
        let code = win_service::run_install_service();
        return if code == 0 {
            ExitCode::SUCCESS
        } else {
            ExitCode::from(code as u8)
        };
    }
    match parse_winlogon_worker_arg(&raw_args) {
        Ok(Some(sid)) => {
            let code = win_service::run_session_worker(sid);
            return if code == 0 {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(code as u8)
            };
        }
        Ok(None) => {}
        Err(err) => {
            attach_parent_console_if_cli();
            eprintln!("error: {err}");
            return ExitCode::from(2);
        }
    }
    if raw_args.iter().any(|a| a == "--check-macos-perms") {
        println!(
            "{{\"screen\":{},\"accessibility\":{}}}",
            iwr_host::macos_screen_capture_permitted(),
            iwr_host::macos_accessibility_permitted(),
        );
        return ExitCode::SUCCESS;
    }

    if raw_args.iter().any(|a| {
        matches!(
            a.as_str(),
            "--headless-host" | "--relay" | "-h" | "--help" | "-V" | "--version"
        )
    }) {
        attach_parent_console_if_cli();
    }

    let cli = match CliOptions::parse_from(&raw_args) {
        Ok(opts) => opts,
        Err(err) => {
            attach_parent_console_if_cli();
            eprintln!("error: {err}");
            std::process::exit(2);
        }
    };

    if cli.show_help {
        print_help();
        return ExitCode::SUCCESS;
    }
    if cli.show_version {
        println!("iwRemote {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }

    if cli.relay {
        let rt = match tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
        {
            Ok(r) => r,
            Err(err) => {
                eprintln!("failed to initialize tokio runtime: {err}");
                return ExitCode::from(1);
            }
        };
        let bind_port = cli.port.unwrap_or(DEFAULT_RELAY_PORT);
        let bind_addr = SocketAddr::from(([0, 0, 0, 0], bind_port));
        let relay = {
            let _enter = rt.enter();
            match start_blind_relay_server(RelayConfig {
                bind_addr,
                auth_token: cli.relay_token,
                ..Default::default()
            }) {
                Ok(server) => server,
                Err(err) => {
                    eprintln!("failed to start blind relay server on {bind_addr}: {err}");
                    return ExitCode::from(1);
                }
            }
        };
        println!(
            "iwRemote blind E2EE relay listening on 0.0.0.0:{}",
            relay.bound_port()
        );
        rt.block_on(wait_for_termination_signal());
        relay.shutdown();
        return ExitCode::SUCCESS;
    }

    let after_update = raw_args.iter().any(|a| a == "--after-update");
    if after_update {
        std::thread::sleep(std::time::Duration::from_millis(350));
    }
    updater_install::cleanup_stale_update_backups();

    let using_default_data_dir = cli.data_dir.is_none()
        && std::env::var("IWR_DATA_DIR")
            .map(|v| v.trim().is_empty())
            .unwrap_or(true);
    let data_dir = cli.data_dir.unwrap_or_else(default_data_dir);
    let download_dir = cli
        .download_dir
        .unwrap_or_else(|| default_download_dir(&data_dir));

    // In GUI mode, configure Per-Monitor V2 DPI awareness and enforce single-instance per data_dir
    // BEFORE spawning Tokio, binding sockets, or creating the event loop.
    let single_instance_guard = if !cli.headless_host {
        enable_per_monitor_dpi_awareness();
        let attempts = if after_update { 40usize } else { 1usize };
        let mut acquired = None;
        for attempt in 0..attempts {
            match SingleInstanceGuard::acquire(&data_dir, cli.raw_deep_link.as_deref()) {
                SingleInstanceAcquire::Primary(guard) => {
                    acquired = Some(guard);
                    break;
                }
                SingleInstanceAcquire::AlreadyRunning if attempt + 1 < attempts => {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
                SingleInstanceAcquire::AlreadyRunning => return ExitCode::SUCCESS,
            }
        }
        if after_update {
            updater_install::cleanup_stale_update_backups();
        }
        acquired
    } else {
        None
    };

    #[cfg(windows)]
    if !cli.fake_capture {
        win_service::auto_install_service_if_elevated();
    }

    let rt = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(r) => r,
        Err(err) => {
            attach_parent_console_if_cli();
            eprintln!("failed to initialize tokio runtime: {err}");
            if !cli.headless_host {
                windows::show_fatal_error_dialog(
                    "iwRemote 启动失败",
                    &format!("无法初始化后台运行环境：\n\n{err}"),
                );
            }
            std::process::exit(1);
        }
    };

    let lan_bind_port = if cli.headless_host && cli.port == Some(0) {
        0
    } else {
        DEFAULT_DISCOVERY_PORT
    };

    let router_cfg = IpcRouterConfig {
        data_dir,
        port_override: cli.port,
        lan_bind_port,
        download_dir,
        initial_deep_link: cli.initial_deep_link,
        auto_accept: cli.auto_accept,
        fake_vdd: cli.fake_vdd,
        fake_windows: cli.fake_windows,
        fake_capture: cli.fake_capture,
        fake_input_log: cli.fake_input_log,
        fake_clipboard: false,
        manage_os_autostart: !cli.headless_host && using_default_data_dir,
    };

    if cli.headless_host {
        let router = {
            let _enter = rt.enter();
            match IpcRouter::start(router_cfg, None, None) {
                Ok(r) => r,
                Err(err) => {
                    eprintln!("failed to start headless host: {err}");
                    std::process::exit(1);
                }
            }
        };
        shutdown::register_emergency_target(&router, None);

        let listen = router.listen_status();
        if !listen.listening {
            eprintln!(
                "headless host failed to listen: {}",
                listen.error.unwrap_or_else(|| "unknown error".to_string())
            );
            shutdown::run_emergency_teardown();
            std::process::exit(1);
        }

        if let Some(ref status_path) = cli.status_file {
            if let Err(err) = write_status_file(status_path, &router) {
                eprintln!("{err}");
                shutdown::run_emergency_teardown();
                std::process::exit(1);
            }
        }

        rt.block_on(wait_for_termination_signal());
        shutdown::run_emergency_teardown();
        return ExitCode::SUCCESS;
    }

    let single_instance_guard = single_instance_guard.map(Arc::new);
    let event_loop = windows::create_event_loop();
    if let Some(ref guard) = single_instance_guard {
        guard.attach_ui_proxy(event_loop.create_proxy());
    }
    let proxy = event_loop.create_proxy();
    let ui_cb: ipc::UiCommandCallback = Arc::new(move |cmd| {
        let _ = proxy.send_event(cmd);
    });

    let router = {
        let _enter = rt.enter();
        match IpcRouter::start(router_cfg, None, Some(ui_cb)) {
            Ok(r) => r,
            Err(err) => {
                if let Some(ref guard) = single_instance_guard {
                    guard.cleanup();
                }
                attach_parent_console_if_cli();
                eprintln!("failed to start iwRemote desktop runtime: {err}");
                windows::show_fatal_error_dialog(
                    "iwRemote 启动失败",
                    &format!("无法启动桌面服务组件：\n\n{err}"),
                );
                std::process::exit(1);
            }
        }
    };

    if let Some(ref status_path) = cli.status_file {
        let _ = write_status_file(status_path, &router);
    }

    let instance_tag = single_instance_guard
        .as_ref()
        .map(|g| g.instance_tag().to_string())
        .unwrap_or_default();

    let on_cleanup: Option<Arc<dyn Fn() + Send + Sync>> =
        single_instance_guard.clone().map(|guard| {
            Arc::new(move || {
                guard.cleanup();
            }) as Arc<dyn Fn() + Send + Sync>
        });

    shutdown::register_emergency_target(&router, on_cleanup.clone());
    #[cfg(unix)]
    shutdown::spawn_unix_signal_handler(rt.handle(), event_loop.create_proxy());

    // Keep single-instance mutex alive for the entire lifetime of the GUI event loop.
    let _keep_single_instance_guard = single_instance_guard;
    windows::run_gui(
        event_loop,
        router,
        cli.start_minimized,
        instance_tag,
        on_cleanup,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_parses_headless_flags_and_positional_iwr_link() {
        let opts = CliOptions::parse_from([
            "--headless-host",
            "--port",
            "0",
            "--data-dir",
            "C:/tmp/iwr-data",
            "--status-file=C:/tmp/status.json",
            "--fake-vdd",
            "--fake-capture",
            "--auto-accept",
        ])
        .expect("parse headless flags");

        assert!(opts.headless_host);
        assert!(!opts.start_minimized);
        assert_eq!(opts.port, Some(0));
        assert_eq!(opts.data_dir, Some(PathBuf::from("C:/tmp/iwr-data")));
        assert_eq!(opts.status_file, Some(PathBuf::from("C:/tmp/status.json")));
        assert!(opts.fake_vdd);
        assert!(opts.fake_capture);
        assert!(opts.auto_accept);

        let raw_link = "iwr://connect?addr=192.168.1.50:21120&fp=a1b2c3d4e5f60718";
        let gui_opts = CliOptions::parse_from([raw_link]).expect("parse deep link");
        assert!(!gui_opts.headless_host);
        assert_eq!(gui_opts.raw_deep_link.as_deref(), Some(raw_link));
        let link = gui_opts.initial_deep_link.expect("deep link parsed");
        assert_eq!(link.addr, "192.168.1.50:21120");
        assert_eq!(link.fingerprint.as_deref(), Some("a1b2c3d4e5f60718"));
    }

    #[test]
    fn cli_parses_autostart_and_minimized_and_rejects_invalid_port() {
        let auto = CliOptions::parse_from(["--autostart"]).expect("parse --autostart");
        assert!(auto.start_minimized);
        assert!(!auto.headless_host);

        let min = CliOptions::parse_from(["--minimized"]).expect("parse --minimized");
        assert!(min.start_minimized);

        let bad_port = CliOptions::parse_from(["--port", "invalid"])
            .expect_err("invalid --port must return error");
        assert!(bad_port.contains("invalid --port"), "got: {bad_port}");

        let missing_port =
            CliOptions::parse_from(["--port"]).expect_err("missing --port value must return error");
        assert!(
            missing_port.contains("missing value"),
            "got: {missing_port}"
        );
    }

    #[test]
    fn cli_parses_winlogon_worker_session_id_forms_and_rejects_invalid() {
        assert_eq!(
            parse_winlogon_worker_arg(&["--headless-host".to_string()]),
            Ok(None)
        );
        assert_eq!(
            parse_winlogon_worker_arg(&["--winlogon-worker".to_string(), "2".to_string()]),
            Ok(Some(2))
        );
        assert_eq!(
            parse_winlogon_worker_arg(&["--winlogon-worker=7".to_string()]),
            Ok(Some(7))
        );
        assert!(parse_winlogon_worker_arg(&["--winlogon-worker".to_string()]).is_err());
        assert!(
            parse_winlogon_worker_arg(&["--winlogon-worker".to_string(), "abc".to_string()])
                .is_err()
        );
    }

    #[test]
    fn cli_parses_relay_and_relay_token_flags_and_rejects_empty_token() {
        let relay_opts = CliOptions::parse_from([
            "--relay",
            "--port",
            "21121",
            "--relay-token",
            "my-secret-token",
        ])
        .expect("parse --relay flags");
        assert!(relay_opts.relay);
        assert_eq!(relay_opts.port, Some(21121));
        assert_eq!(relay_opts.relay_token.as_deref(), Some("my-secret-token"));
        let dbg_str = format!("{relay_opts:?}");
        assert!(
            !dbg_str.contains("my-secret-token"),
            "Debug formatting must never leak relay_token"
        );

        let inline = CliOptions::parse_from(["--relay", "--relay-token=inline-tok"])
            .expect("parse inline --relay-token");
        assert!(inline.relay);
        assert_eq!(inline.relay_token.as_deref(), Some("inline-tok"));

        assert!(CliOptions::parse_from(["--relay", "--relay-token"]).is_err());
        assert!(CliOptions::parse_from(["--relay", "--relay-token="]).is_err());
        assert!(CliOptions::parse_from(["--relay", "--relay-token", "   "]).is_err());
    }
}
