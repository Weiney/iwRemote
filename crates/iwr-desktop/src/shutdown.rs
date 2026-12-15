use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex, Once, Weak};
use std::time::Duration;

use crate::ipc::IpcRouter;

const PANIC_TEARDOWN_TIMEOUT: Duration = Duration::from_secs(3);

struct ShutdownTarget {
    router: Weak<IpcRouter>,
    on_cleanup: Option<Arc<dyn Fn() + Send + Sync>>,
}

static EMERGENCY_SHUTDOWN_DONE: AtomicBool = AtomicBool::new(false);
static PANIC_IN_PROGRESS: AtomicBool = AtomicBool::new(false);
static PANIC_HOOK_ONCE: Once = Once::new();
static SHUTDOWN_TARGET: Mutex<Option<ShutdownTarget>> = Mutex::new(None);

pub fn register_emergency_target(
    router: &Arc<IpcRouter>,
    on_cleanup: Option<Arc<dyn Fn() + Send + Sync>>,
) {
    let mut guard = SHUTDOWN_TARGET.lock().unwrap_or_else(|e| e.into_inner());
    *guard = Some(ShutdownTarget {
        router: Arc::downgrade(router),
        on_cleanup,
    });
    EMERGENCY_SHUTDOWN_DONE.store(false, Ordering::Release);
}

pub fn run_emergency_teardown() {
    if EMERGENCY_SHUTDOWN_DONE.swap(true, Ordering::AcqRel) {
        return;
    }
    let target = SHUTDOWN_TARGET
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    if let Some(t) = target {
        if let Some(router) = t.router.upgrade() {
            router.shutdown();
        }
        if let Some(cb) = t.on_cleanup {
            cb();
        }
    }
}

fn run_bounded_panic_teardown() {
    let (tx, rx) = mpsc::sync_channel::<()>(1);
    let spawned = std::thread::Builder::new()
        .name("iwr-panic-teardown".to_string())
        .spawn(move || {
            run_emergency_teardown();
            let _ = tx.send(());
        });
    match spawned {
        Ok(_) => {
            if rx.recv_timeout(PANIC_TEARDOWN_TIMEOUT).is_err() {
                eprintln!(
                    "[iwr-desktop] panic emergency teardown exceeded {:?}, continuing abort",
                    PANIC_TEARDOWN_TIMEOUT
                );
            }
        }
        Err(_) => {
            run_emergency_teardown();
        }
    }
}

pub fn install_panic_hook() {
    PANIC_HOOK_ONCE.call_once(|| {
        let default_hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if !PANIC_IN_PROGRESS.swap(true, Ordering::AcqRel) {
                run_bounded_panic_teardown();
                PANIC_IN_PROGRESS.store(false, Ordering::Release);
            }
            default_hook(info);
        }));
    });
}

#[cfg(unix)]
async fn wait_optional_signal(sig: &mut Option<tokio::signal::unix::Signal>) {
    match sig {
        Some(stream) => {
            let _ = stream.recv().await;
        }
        None => std::future::pending::<()>().await,
    }
}

#[cfg(unix)]
fn register_unix_signals(
    rt_handle: &tokio::runtime::Handle,
) -> (
    Option<tokio::signal::unix::Signal>,
    Option<tokio::signal::unix::Signal>,
    Option<tokio::signal::unix::Signal>,
) {
    use tokio::signal::unix::{signal, SignalKind};

    let _enter = rt_handle.enter();
    let reg = |kind, name| match signal(kind) {
        Ok(s) => Some(s),
        Err(err) => {
            eprintln!("[iwr-desktop] failed registering {name} handler: {err}");
            None
        }
    };
    (
        reg(SignalKind::terminate(), "SIGTERM"),
        reg(SignalKind::interrupt(), "SIGINT"),
        reg(SignalKind::hangup(), "SIGHUP"),
    )
}

#[cfg(unix)]
pub fn spawn_unix_signal_handler(
    rt_handle: &tokio::runtime::Handle,
    ui_proxy: tao::event_loop::EventLoopProxy<crate::ipc::DesktopUiCmd>,
) {
    let (mut sigterm, mut sigint, mut sighup) = register_unix_signals(rt_handle);

    if sigterm.is_none() && sigint.is_none() && sighup.is_none() {
        return;
    }

    rt_handle.spawn(async move {
        let sig_name = tokio::select! {
            _ = wait_optional_signal(&mut sigterm) => "SIGTERM",
            _ = wait_optional_signal(&mut sigint) => "SIGINT",
            _ = wait_optional_signal(&mut sighup) => "SIGHUP",
        };
        eprintln!("[iwr-desktop] received {sig_name}, running emergency shutdown...");
        let _ = ui_proxy.send_event(crate::ipc::DesktopUiCmd::QuitApp);
        let _ = tokio::time::timeout(
            PANIC_TEARDOWN_TIMEOUT,
            tokio::task::spawn_blocking(run_emergency_teardown),
        )
        .await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        std::process::exit(0);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn emergency_teardown_runs_registered_cleanup_once_idempotently() {
        let _guard = SHUTDOWN_TARGET.lock().unwrap_or_else(|e| e.into_inner());
        drop(_guard);

        let dir = std::env::temp_dir().join(format!(
            "iwr-desktop-shutdown-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);

        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("build test tokio runtime");
        let _enter = rt.enter();

        let cfg = crate::ipc::IpcRouterConfig {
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
        };
        let router = IpcRouter::start(cfg, None, None).expect("start router");
        let cleanup_calls = Arc::new(AtomicUsize::new(0));
        let cleanup_clone = cleanup_calls.clone();

        register_emergency_target(
            &router,
            Some(Arc::new(move || {
                cleanup_clone.fetch_add(1, Ordering::AcqRel);
            })),
        );

        run_emergency_teardown();
        run_emergency_teardown();

        assert_eq!(cleanup_calls.load(Ordering::Acquire), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn register_unix_signals_succeeds_outside_ambient_tokio_context() {
        let (sigterm_ok, sigint_ok, sighup_ok) = std::thread::spawn(|| {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .unwrap();
            let (sigterm, sigint, sighup) = register_unix_signals(rt.handle());
            (sigterm.is_some(), sigint.is_some(), sighup.is_some())
        })
        .join()
        .expect("signal registration thread must not panic outside Tokio context");

        assert!(sigterm_ok, "expected SIGTERM signal stream");
        assert!(sigint_ok, "expected SIGINT signal stream");
        assert!(sighup_ok, "expected SIGHUP signal stream");
    }
}
