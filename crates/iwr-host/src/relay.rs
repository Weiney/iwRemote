use std::collections::HashMap;
use std::fmt;
use std::io;
use std::net::{SocketAddr, TcpListener as StdTcpListener};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::net::{TcpListener as TokioTcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot, watch, Semaphore};
use tokio_tungstenite::WebSocketStream;

use crate::relay_http::run_relay_accept_loop;

pub use crate::relay_bridge::build_relay_bind_transcript;
pub use iwr_protocol::{build_relay_connect_endpoint, normalize_relay_base_url};

pub const DEFAULT_RELAY_PORT: u16 = 21121;

#[derive(Clone)]
pub struct RelayConfig {
    pub bind_addr: SocketAddr,
    pub auth_token: Option<String>,
    pub max_pending_pairs: usize,
    pub pair_timeout: Duration,
    pub keepalive_interval: Duration,
    pub idle_timeout: Duration,
}

impl fmt::Debug for RelayConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RelayConfig")
            .field("bind_addr", &self.bind_addr)
            .field(
                "has_auth_token",
                &self.auth_token.as_deref().is_some_and(|t| !t.is_empty()),
            )
            .field("max_pending_pairs", &self.max_pending_pairs)
            .field("pair_timeout", &self.pair_timeout)
            .field("keepalive_interval", &self.keepalive_interval)
            .field("idle_timeout", &self.idle_timeout)
            .finish()
    }
}

impl Default for RelayConfig {
    fn default() -> Self {
        Self {
            bind_addr: SocketAddr::from(([0, 0, 0, 0], DEFAULT_RELAY_PORT)),
            auth_token: None,
            max_pending_pairs: 128,
            pair_timeout: Duration::from_secs(10),
            keepalive_interval: Duration::from_secs(20),
            idle_timeout: Duration::from_secs(60),
        }
    }
}

pub(crate) struct RegisteredHost {
    pub conn_id: u64,
    pub incoming_tx: mpsc::Sender<String>,
    pub replace_tx: watch::Sender<bool>,
}

pub(crate) struct RelayState {
    pub bound_addr: SocketAddr,
    pub config: RelayConfig,
    pub next_conn_id: AtomicU64,
    pub hosts: Mutex<HashMap<String, RegisteredHost>>,
    pub pending_pairs: Mutex<HashMap<String, oneshot::Sender<WebSocketStream<TcpStream>>>>,
    pub pending_sem: Arc<Semaphore>,
    pub shutdown_once: AtomicBool,
    pub shutdown_tx: watch::Sender<bool>,
    pub shutdown_rx: watch::Receiver<bool>,
}

impl RelayState {
    pub(crate) fn registered_host_count(&self) -> usize {
        self.hosts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .filter(|h| !h.incoming_tx.is_closed())
            .count()
    }

    pub(crate) fn shutdown(&self) {
        if !self.shutdown_once.swap(true, Ordering::AcqRel) {
            let _ = self.shutdown_tx.send(true);
            self.pending_pairs
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clear();
            self.hosts
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clear();
        }
    }
}

pub(crate) struct HostRegGuard {
    pub state: Arc<RelayState>,
    pub fp: String,
    pub conn_id: u64,
}

impl Drop for HostRegGuard {
    fn drop(&mut self) {
        let mut guard = self.state.hosts.lock().unwrap_or_else(|e| e.into_inner());
        if guard.get(&self.fp).is_some_and(|r| r.conn_id == self.conn_id) {
            guard.remove(&self.fp);
        }
    }
}

pub(crate) struct PendingPairGuard {
    pub state: Arc<RelayState>,
    pub pair_id: Option<String>,
}

impl Drop for PendingPairGuard {
    fn drop(&mut self) {
        if let Some(ref id) = self.pair_id {
            self.state
                .pending_pairs
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(id);
        }
    }
}

pub struct BlindRelayServer {
    state: Arc<RelayState>,
}

impl BlindRelayServer {
    pub fn bound_addr(&self) -> SocketAddr {
        self.state.bound_addr
    }

    pub fn bound_port(&self) -> u16 {
        self.state.bound_addr.port()
    }

    pub fn registered_hosts(&self) -> usize {
        self.state.registered_host_count()
    }

    pub fn shutdown(&self) {
        self.state.shutdown();
    }
}

impl Drop for BlindRelayServer {
    fn drop(&mut self) {
        self.state.shutdown();
    }
}

pub fn start_blind_relay_server(config: RelayConfig) -> Result<BlindRelayServer, io::Error> {
    let std_listener = StdTcpListener::bind(config.bind_addr)?;
    std_listener.set_nonblocking(true)?;
    let bound_addr = std_listener.local_addr()?;
    let max_pending = config.max_pending_pairs.max(1);
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let state = Arc::new(RelayState {
        bound_addr,
        config,
        next_conn_id: AtomicU64::new(1),
        hosts: Mutex::new(HashMap::new()),
        pending_pairs: Mutex::new(HashMap::new()),
        pending_sem: Arc::new(Semaphore::new(max_pending)),
        shutdown_once: AtomicBool::new(false),
        shutdown_tx,
        shutdown_rx,
    });
    let loop_state = Arc::clone(&state);
    if let Ok(rt_handle) = tokio::runtime::Handle::try_current() {
        let _enter = rt_handle.enter();
        let listener = TokioTcpListener::from_std(std_listener)?;
        rt_handle.spawn(run_relay_accept_loop(listener, loop_state));
    } else {
        std::thread::Builder::new()
            .name("iwr-blind-relay".to_string())
            .spawn(move || {
                if let Ok(rt) = tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .enable_all()
                    .build()
                {
                    rt.block_on(async move {
                        if let Ok(listener) = TokioTcpListener::from_std(std_listener) {
                            run_relay_accept_loop(listener, loop_state).await;
                        }
                    });
                }
            })?;
    }
    Ok(BlindRelayServer { state })
}
