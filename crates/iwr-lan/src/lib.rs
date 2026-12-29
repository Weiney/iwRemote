use std::collections::{BTreeMap, HashSet};
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs, UdpSocket as StdUdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use iwr_protocol::{
    normalize_host_addr, Platform, DEFAULT_DIRECT_PORT, DEFAULT_DISCOVERY_PORT,
    DISCOVERY_MULTICAST_IPV4, PROTOCOL_VERSION,
};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpStream, UdpSocket as TokioUdpSocket};
use tokio::sync::{broadcast, mpsc, Notify, Semaphore};

#[cfg(unix)]
mod mac_unix;
#[cfg(target_os = "windows")]
mod mac_win32;
pub mod wol;

pub use wol::{
    build_magic_packet, detect_primary_mac_addr, format_mac_bytes, normalize_mac_addr,
    parse_mac_bytes, resolve_wol_ipv4_target, send_wake_on_lan, WakeOnLanReport, DEFAULT_WOL_PORT,
    FALLBACK_WOL_PORT, MAGIC_PACKET_BYTES,
};

pub fn cached_primary_mac_addr() -> Option<String> {
    static CACHE: Mutex<Option<(u64, Option<String>)>> = Mutex::new(None);
    let now = now_epoch_ms();
    if let Ok(guard) = CACHE.lock() {
        if let Some((fetched_at, ref cached)) = *guard {
            if fetched_at > 0 && now.saturating_sub(fetched_at) < HOST_IPS_CACHE_TTL_MS {
                return cached.clone();
            }
        }
    }
    let detected = detect_primary_mac_addr();
    if let Ok(mut guard) = CACHE.lock() {
        *guard = Some((now_epoch_ms().max(1), detected.clone()));
    }
    detected
}

pub const MAX_BEACON_BYTES: usize = 512;
const MAX_PACKET_BYTES: usize = 2048;
const MAX_LAN_PEERS: usize = 256;
const MAX_BEACON_RAW_ADDRS: usize = 16;
const HOST_IPS_CACHE_TTL_MS: u64 = 20_000;
const MULTICAST_REJOIN_INTERVAL_SECS: u64 = 15;
const DIRECT_SCAN_INTERVAL_SECS: u64 = 30;
const MAX_SCAN_IPS_PER_SWEEP: usize = 768;
const MAX_DIRECT_SCAN_PORTS: usize = 3;
const UDP_PROBE_BATCH_SIZE: usize = 32;
const UDP_PROBE_BATCH_DELAY_MS: u64 = 4;
const TCP_SCAN_CONCURRENCY: usize = 48;
const TCP_CONNECT_TIMEOUT_MS: u64 = 280;
const TCP_HTTP_TOTAL_TIMEOUT_MS: u64 = 500;
const MAX_HTTP_BEACON_RESPONSE_BYTES: usize = 4096;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BeaconIdentity {
    pub fingerprint: String,
    pub name: String,
    pub platform: Platform,
    pub port: u16,
    pub addrs: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mac: Option<String>,
}

impl BeaconIdentity {
    pub fn new(
        fingerprint: impl Into<String>,
        name: impl Into<String>,
        platform: Platform,
        port: u16,
        addrs: Vec<String>,
    ) -> Self {
        Self {
            fingerprint: fingerprint.into(),
            name: name.into(),
            platform,
            port: if port == 0 { DEFAULT_DIRECT_PORT } else { port },
            addrs,
            mac: None,
        }
    }

    pub fn with_mac(mut self, mac: Option<String>) -> Self {
        self.mac = mac.as_deref().and_then(normalize_mac_addr);
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum LanBeaconTag {
    #[default]
    #[serde(rename = "iwr-beacon")]
    IwrBeacon,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LanBeacon {
    pub t: LanBeaconTag,
    pub proto: u32,
    pub fingerprint: String,
    pub name: String,
    pub platform: Platform,
    pub port: u16,
    pub addrs: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mac: Option<String>,
}

impl LanBeacon {
    pub fn from_identity(identity: &BeaconIdentity) -> Self {
        let fallback_ips = if identity.addrs.is_empty() {
            enumerate_host_ips()
        } else {
            Vec::new()
        };
        Self::from_identity_with_ips(identity, &fallback_ips)
    }

    fn from_identity_with_ips(identity: &BeaconIdentity, fallback_ips: &[IpAddr]) -> Self {
        let port = if identity.port == 0 {
            DEFAULT_DIRECT_PORT
        } else {
            identity.port
        };
        let raw_addrs = if identity.addrs.is_empty() {
            format_host_addrs_from_ips(fallback_ips, port)
        } else {
            identity.addrs.clone()
        };
        let mut normalized = Vec::new();
        for addr in raw_addrs {
            if let Some(clean) = normalize_host_addr(&addr, port) {
                if !normalized.contains(&clean) {
                    normalized.push(clean);
                }
            }
        }
        if normalized.is_empty() {
            normalized.push(format!("127.0.0.1:{port}"));
        }
        Self {
            t: LanBeaconTag::IwrBeacon,
            proto: PROTOCOL_VERSION,
            fingerprint: identity.fingerprint.to_ascii_lowercase(),
            name: identity.name.clone(),
            platform: identity.platform,
            port,
            addrs: normalized,
            mac: identity.mac.as_deref().and_then(normalize_mac_addr),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum LanProbeTag {
    #[default]
    #[serde(rename = "iwr-discover")]
    IwrDiscover,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LanProbe {
    pub t: LanProbeTag,
    pub proto: u32,
}

impl Default for LanProbe {
    fn default() -> Self {
        Self {
            t: LanProbeTag::IwrDiscover,
            proto: PROTOCOL_VERSION,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(tag = "t")]
enum IncomingLanPacket {
    #[serde(rename = "iwr-discover")]
    Discover { proto: u32 },
    #[serde(rename = "iwr-beacon", rename_all = "camelCase")]
    Beacon {
        proto: u32,
        fingerprint: String,
        name: String,
        platform: Platform,
        port: u16,
        #[serde(default)]
        addrs: Vec<String>,
        #[serde(default)]
        mac: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LanPeer {
    pub fingerprint: String,
    pub name: String,
    pub platform: Platform,
    pub port: u16,
    pub addrs: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mac: Option<String>,
    pub last_seen_ms: u64,
}

#[derive(Debug, Clone)]
pub struct LanDiscoveryOptions {
    pub bind_addr: SocketAddr,
    pub multicast_v4: Option<Ipv4Addr>,
    pub broadcast_targets: Vec<SocketAddr>,
    pub beacon_interval_ms: u64,
    pub peer_ttl_ms: u64,
    pub local_fingerprint: Option<String>,
    pub beacon: Option<BeaconIdentity>,
}

impl Default for LanDiscoveryOptions {
    fn default() -> Self {
        Self {
            bind_addr: SocketAddr::from(([0, 0, 0, 0], DEFAULT_DISCOVERY_PORT)),
            multicast_v4: Some(Ipv4Addr::from(DISCOVERY_MULTICAST_IPV4)),
            broadcast_targets: vec![SocketAddr::from((
                [255, 255, 255, 255],
                DEFAULT_DISCOVERY_PORT,
            ))],
            beacon_interval_ms: 3_000,
            peer_ttl_ms: 10_000,
            local_fingerprint: None,
            beacon: None,
        }
    }
}

struct ObservedBeacon {
    fingerprint: String,
    name: String,
    platform: Platform,
    port: u16,
    raw_addrs: Vec<String>,
    raw_mac: Option<String>,
}

enum DiscoveryCmd {
    ProbeNow,
    AnnounceNow,
    Shutdown,
}

struct CachedHostIps {
    ips: Vec<IpAddr>,
    fetched_at_ms: u64,
}

// A declaration is not evidence that the interface replied.
struct CachedPeer {
    peer: LanPeer,
    senders: Vec<(String, u64)>,
}

pub fn is_unmatched_private_neighbor(addr: &str, hosts: &[String]) -> bool {
    let Ok(SocketAddr::V4(sender)) = addr.parse() else { return false };
    is_rfc1918_ipv4(*sender.ip())
        && !hosts.iter().any(|a| a == addr)
        && hosts.iter().any(|a| {
            matches!(a.parse(), Ok(SocketAddr::V4(host)) if host.ip().octets()[..3] == sender.ip().octets()[..3])
        })
}

struct SharedState {
    peers: Mutex<BTreeMap<String, CachedPeer>>,
    beacon: RwLock<Option<BeaconIdentity>>,
    cached_ips: RwLock<CachedHostIps>,
    broadcast_targets: RwLock<Vec<SocketAddr>>,
    discovered_subnet_broadcasts: RwLock<Vec<SocketAddr>>,
    discovered_subnets: RwLock<Vec<(Ipv4Addr, Ipv4Addr)>>,
    scan_hints: RwLock<Vec<SocketAddr>>,
    direct_scan_ports: RwLock<Vec<u16>>,
    scan_in_progress: AtomicBool,
    rescan_requested: AtomicBool,
    manual_rescan_requested: AtomicBool,
    background_scan_paused: AtomicBool,
    #[cfg(test)]
    direct_scan_runs: std::sync::atomic::AtomicU64,
    stopped: AtomicBool,
    shutdown_notify: Notify,
    multicast_target: Option<SocketAddr>,
    discovery_port: u16,
    enable_auto_network_discovery: bool,
    local_fingerprint: Option<String>,
    peer_ttl_ms: u64,
    events_tx: broadcast::Sender<Vec<LanPeer>>,
    cmd_tx: mpsc::UnboundedSender<DiscoveryCmd>,
    #[cfg(target_os = "macos")]
    bonjour_handle: Arc<Mutex<Option<(BonjourRegistration, DnsSdHandle)>>>,
    #[cfg(target_os = "macos")]
    bonjour_stopped: Arc<AtomicBool>,
}

impl SharedState {
    async fn wait_shutdown(&self) {
        loop {
            if self.stopped.load(Ordering::Acquire) {
                return;
            }
            let notified = self.shutdown_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.stopped.load(Ordering::Acquire) {
                return;
            }
            notified.await;
        }
    }
    fn current_beacon_fingerprint(&self) -> Option<String> {
        self.beacon
            .read()
            .ok()
            .and_then(|g| g.as_ref().map(|b| b.fingerprint.clone()))
    }

    fn is_self_fingerprint(&self, fp: &str) -> bool {
        if let Some(ref own) = self.local_fingerprint {
            if own.eq_ignore_ascii_case(fp) {
                return true;
            }
        }
        if let Some(beacon_fp) = self.current_beacon_fingerprint() {
            if beacon_fp.eq_ignore_ascii_case(fp) {
                return true;
            }
        }
        false
    }

    async fn resolve_beacon(&self) -> Option<LanBeacon> {
        let identity = {
            let guard = self.beacon.read().ok()?;
            guard.clone()
        }?;

        if !identity.addrs.is_empty() {
            return Some(LanBeacon::from_identity_with_ips(&identity, &[]));
        }

        let now = now_epoch_ms();
        let cached = {
            let guard = self.cached_ips.read().unwrap_or_else(|e| e.into_inner());
            if guard.fetched_at_ms > 0
                && now.saturating_sub(guard.fetched_at_ms) < HOST_IPS_CACHE_TTL_MS
            {
                Some(guard.ips.clone())
            } else {
                None
            }
        };

        let ips = match cached {
            Some(existing) => existing,
            None => {
                let fresh = tokio::task::spawn_blocking(enumerate_host_ips)
                    .await
                    .unwrap_or_default();
                let mut guard = self.cached_ips.write().unwrap_or_else(|e| e.into_inner());
                guard.ips = fresh.clone();
                guard.fetched_at_ms = now_epoch_ms().max(1);
                fresh
            }
        };

        Some(LanBeacon::from_identity_with_ips(&identity, &ips))
    }

    fn all_targets(&self) -> Vec<SocketAddr> {
        let mut out = Vec::new();
        if let Some(mc) = self.multicast_target {
            out.push(mc);
        }
        if let Ok(guard) = self.broadcast_targets.read() {
            for &t in guard.iter() {
                if !out.contains(&t) {
                    out.push(t);
                }
            }
        }
        if self.enable_auto_network_discovery {
            if let Ok(guard) = self.discovered_subnet_broadcasts.read() {
                for &t in guard.iter() {
                    if !out.contains(&t) {
                        out.push(t);
                    }
                }
            }
        }
        out
    }

    fn snapshot_and_prune(&self, now: u64) -> (Vec<LanPeer>, bool) {
        let beacon_fp = self.current_beacon_fingerprint();
        let mut guard = self.peers.lock().unwrap_or_else(|e| e.into_inner());
        let before = guard.len();
        let ttl = self.peer_ttl_ms;
        guard.retain(|fp, p| {
            let is_own = self
                .local_fingerprint
                .as_deref()
                .is_some_and(|own| own.eq_ignore_ascii_case(fp))
                || beacon_fp
                    .as_deref()
                    .is_some_and(|bfp| bfp.eq_ignore_ascii_case(fp));
            !is_own && now.saturating_sub(p.peer.last_seen_ms) <= ttl
        });
        let changed = guard.len() != before;
        let mut list: Vec<LanPeer> = guard.values().map(|p| p.peer.clone()).collect();
        list.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.fingerprint.cmp(&b.fingerprint)));
        (list, changed)
    }

    fn record_beacon(&self, observed: ObservedBeacon, src_addr: SocketAddr) {
        let ObservedBeacon {
            fingerprint,
            name,
            platform,
            port,
            raw_addrs,
            raw_mac,
        } = observed;
        if port == 0 || !is_valid_fingerprint(&fingerprint) {
            return;
        }
        let fp = fingerprint.to_ascii_lowercase();
        if self.is_self_fingerprint(&fp) {
            return;
        }

        let mut addrs = Vec::new();
        for item in raw_addrs.into_iter().take(MAX_BEACON_RAW_ADDRS) {
            if let Some(norm) = normalize_host_addr(&item, port) {
                if !norm.starts_with("localhost:")
                    && !norm.parse::<SocketAddr>().is_ok_and(|a| a.ip().is_loopback())
                    && !addrs.contains(&norm)
                {
                    addrs.push(norm);
                }
            }
        }
        let clean_name = truncate_utf8(&name, 64);
        let incoming_mac = raw_mac.as_deref().and_then(normalize_mac_addr);
        let now = now_epoch_ms();
        let mut updated_peer = LanPeer {
            fingerprint: fp.clone(),
            name: if clean_name.is_empty() {
                fp.clone()
            } else {
                clean_name
            },
            platform,
            port,
            addrs,
            mac: incoming_mac,
            last_seen_ms: now,
        };

        let beacon_fp = self.current_beacon_fingerprint();
        let should_emit = {
            let mut guard = self.peers.lock().unwrap_or_else(|e| e.into_inner());
            let ttl = self.peer_ttl_ms;
            let before_len = guard.len();
            guard.retain(|k, p| {
                let is_own = self
                    .local_fingerprint
                    .as_deref()
                    .is_some_and(|own| own.eq_ignore_ascii_case(k))
                    || beacon_fp
                        .as_deref()
                        .is_some_and(|bfp| bfp.eq_ignore_ascii_case(k));
                !is_own && now.saturating_sub(p.peer.last_seen_ms) <= ttl
            });
            let pruned = guard.len() != before_len;

            let hosts = &mut updated_peer.addrs;
            let mut senders = guard
                .get(&fp)
                .filter(|prev| prev.peer.port == port)
                .map(|prev| prev.senders.clone())
                .unwrap_or_default();
            senders.retain(|(_, seen)| now.saturating_sub(*seen) <= ttl);
            if is_routable_ip(src_addr.ip(), hosts.is_empty()) {
                let addr = SocketAddr::new(src_addr.ip(), port).to_string();
                if let Some((_, seen)) = senders.iter_mut().find(|(a, _)| a == &addr) {
                    *seen = now;
                } else {
                    if senders.len() == MAX_BEACON_RAW_ADDRS {
                        senders.remove(0);
                    }
                    senders.push((addr, now));
                }
            }
            hosts.sort_by_key(|a| !senders.iter().any(|(s, _)| s == a));
            let declared = hosts.len();
            for (addr, _) in &senders {
                if !hosts.contains(addr) && !is_unmatched_private_neighbor(addr, &hosts[..declared])
                    && (declared == 0 || !addr.parse::<SocketAddr>().is_ok_and(|a| a.ip().is_loopback()))
                {
                    hosts.push(addr.clone());
                }
            }
            if hosts.is_empty() {
                return;
            }
            if updated_peer.mac.is_none() {
                updated_peer.mac = guard.get(&fp).and_then(|prev| prev.peer.mac.clone());
            }

            let metadata_changed = match guard.get(&fp).map(|p| &p.peer) {
                Some(prev) => {
                    prev.name != updated_peer.name
                        || prev.platform != updated_peer.platform
                        || prev.port != updated_peer.port
                        || prev.addrs != updated_peer.addrs
                        || prev.mac != updated_peer.mac
                }
                None => true,
            };
            let mut evicted = false;
            if !guard.contains_key(&fp) {
                while guard.len() >= MAX_LAN_PEERS {
                    if let Some(oldest_fp) = guard
                        .iter()
                        .min_by(|(ka, pa), (kb, pb)| {
                            pa.peer.last_seen_ms
                                .cmp(&pb.peer.last_seen_ms)
                                .then_with(|| ka.cmp(kb))
                        })
                        .map(|(k, _)| k.clone())
                    {
                        guard.remove(&oldest_fp);
                        evicted = true;
                    } else {
                        break;
                    }
                }
            }
            guard.insert(fp, CachedPeer { peer: updated_peer, senders });
            pruned || evicted || metadata_changed
        };

        if should_emit {
            let (snapshot, _) = self.snapshot_and_prune(now);
            let _ = self.events_tx.send(snapshot);
        }
    }
}

pub struct LanDiscoveryService;

#[derive(Clone)]
pub struct LanDiscoveryHandle {
    local_addr: SocketAddr,
    state: Arc<SharedState>,
}

impl LanDiscoveryService {
    pub fn start(opts: LanDiscoveryOptions) -> Result<LanDiscoveryHandle, io::Error> {
        Self::start_with_flags(opts, None)
    }

    fn start_with_flags(
        opts: LanDiscoveryOptions,
        override_flags: Option<(bool, bool)>,
    ) -> Result<LanDiscoveryHandle, io::Error> {
        let target_port = if opts.bind_addr.port() == 0 {
            DEFAULT_DISCOVERY_PORT
        } else {
            opts.bind_addr.port()
        };

        let (std_sock, fell_back_to_ephemeral) = match StdUdpSocket::bind(opts.bind_addr) {
            Ok(sock) => (sock, false),
            Err(err)
                if opts.bind_addr.port() != 0
                    && (err.kind() == io::ErrorKind::AddrInUse
                        || (cfg!(windows)
                            && opts.bind_addr.port() >= 1024
                            && err.kind() == io::ErrorKind::PermissionDenied)) =>
            {
                let fallback_bind = SocketAddr::new(opts.bind_addr.ip(), 0);
                let sock = StdUdpSocket::bind(fallback_bind)?;
                (sock, true)
            }
            Err(err) => return Err(err),
        };

        let local_addr = std_sock.local_addr()?;
        let _ = std_sock.set_broadcast(true);

        let multicast_target = opts.multicast_v4.map(|group| {
            let _ = std_sock.set_multicast_loop_v4(true);
            let _ = std_sock.join_multicast_v4(&group, &Ipv4Addr::UNSPECIFIED);
            SocketAddr::from((group, target_port))
        });

        let mut broadcast_targets = opts.broadcast_targets;
        for target in &mut broadcast_targets {
            if target.port() == 0 {
                target.set_port(target_port);
            }
        }
        if fell_back_to_ephemeral {
            let local_target = match opts.bind_addr.ip() {
                IpAddr::V4(_) => SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), target_port),
                IpAddr::V6(_) => SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), target_port),
            };
            if !broadcast_targets.contains(&local_target) {
                broadcast_targets.push(local_target);
            }
        }

        std_sock.set_nonblocking(true)?;

        let (enable_auto_network_discovery, enable_bonjour) = match override_flags {
            Some((auto_net, bonjour)) => (auto_net, bonjour),
            None => {
                let auto_net = opts.bind_addr.port() == DEFAULT_DISCOVERY_PORT
                    && !opts.bind_addr.ip().is_loopback();
                (auto_net, auto_net && !fell_back_to_ephemeral)
            }
        };

        let (events_tx, _) = broadcast::channel(32);
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();

        let state = Arc::new(SharedState {
            peers: Mutex::new(BTreeMap::new()),
            beacon: RwLock::new(opts.beacon),
            cached_ips: RwLock::new(CachedHostIps {
                ips: Vec::new(),
                fetched_at_ms: 0,
            }),
            broadcast_targets: RwLock::new(broadcast_targets),
            discovered_subnet_broadcasts: RwLock::new(Vec::new()),
            discovered_subnets: RwLock::new(Vec::new()),
            scan_hints: RwLock::new(Vec::new()),
            direct_scan_ports: RwLock::new(vec![DEFAULT_DIRECT_PORT]),
            scan_in_progress: AtomicBool::new(false),
            rescan_requested: AtomicBool::new(false),
            manual_rescan_requested: AtomicBool::new(false),
            background_scan_paused: AtomicBool::new(false),
            #[cfg(test)]
            direct_scan_runs: std::sync::atomic::AtomicU64::new(0),
            stopped: AtomicBool::new(false),
            shutdown_notify: Notify::new(),
            multicast_target,
            discovery_port: target_port,
            enable_auto_network_discovery,
            local_fingerprint: opts.local_fingerprint.map(|s| s.to_ascii_lowercase()),
            peer_ttl_ms: opts.peer_ttl_ms.max(50),
            events_tx,
            cmd_tx,
            #[cfg(target_os = "macos")]
            bonjour_handle: Arc::new(Mutex::new(None)),
            #[cfg(target_os = "macos")]
            bonjour_stopped: Arc::new(AtomicBool::new(false)),
        });

        let beacon_interval_ms = opts.beacon_interval_ms.max(100);
        let loop_state = state.clone();

        if let Ok(rt_handle) = tokio::runtime::Handle::try_current() {
            let _guard = rt_handle.enter();
            let sock = TokioUdpSocket::from_std(std_sock)?;
            rt_handle.spawn(run_discovery_loop(
                sock,
                loop_state,
                cmd_rx,
                beacon_interval_ms,
                enable_bonjour,
            ));
        } else {
            std::thread::Builder::new()
                .name("iwr-lan-discovery".to_string())
                .spawn(move || {
                    let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                    else {
                        return;
                    };
                    rt.block_on(async move {
                        let Ok(sock) = TokioUdpSocket::from_std(std_sock) else {
                            return;
                        };
                        run_discovery_loop(
                            sock,
                            loop_state,
                            cmd_rx,
                            beacon_interval_ms,
                            enable_bonjour,
                        )
                        .await;
                    });
                })?;
        }

        Ok(LanDiscoveryHandle { local_addr, state })
    }
}

impl LanDiscoveryHandle {
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    pub fn multicast_target(&self) -> Option<SocketAddr> {
        self.state.multicast_target
    }

    pub fn peers(&self) -> Vec<LanPeer> {
        let (list, changed) = self.state.snapshot_and_prune(now_epoch_ms());
        if changed {
            let _ = self.state.events_tx.send(list.clone());
        }
        list
    }

    pub fn probe_now(&self) {
        let _ = self.state.cmd_tx.send(DiscoveryCmd::ProbeNow);
    }

    pub fn set_background_scan_paused(&self, paused: bool) {
        self.state
            .background_scan_paused
            .store(paused, Ordering::Release);
    }

    pub fn is_background_scan_paused(&self) -> bool {
        self.state.background_scan_paused.load(Ordering::Acquire)
    }

    pub fn announce_now(&self) {
        let _ = self.state.cmd_tx.send(DiscoveryCmd::AnnounceNow);
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Vec<LanPeer>> {
        self.state.events_tx.subscribe()
    }

    pub fn set_beacon_info(&self, beacon: Option<BeaconIdentity>) {
        if let Ok(mut guard) = self.state.beacon.write() {
            *guard = beacon;
        }
        let (snapshot, changed) = self.state.snapshot_and_prune(now_epoch_ms());
        if changed {
            let _ = self.state.events_tx.send(snapshot);
        }
        let _ = self.state.cmd_tx.send(DiscoveryCmd::AnnounceNow);
    }

    pub fn add_broadcast_target(&self, target: SocketAddr) {
        if let Ok(mut guard) = self.state.broadcast_targets.write() {
            if !guard.contains(&target) {
                guard.push(target);
            }
        }
    }

    pub fn set_broadcast_targets(&self, targets: Vec<SocketAddr>) {
        if let Ok(mut guard) = self.state.broadcast_targets.write() {
            *guard = targets;
        }
    }

    pub fn set_scan_hints(&self, hints: Vec<SocketAddr>) {
        let mut clean = Vec::new();
        for mut addr in hints {
            if !is_routable_ip(addr.ip(), false) {
                continue;
            }
            if addr.port() == 0 {
                addr.set_port(DEFAULT_DIRECT_PORT);
            }
            if !clean.contains(&addr) {
                clean.push(addr);
            }
        }
        if let Ok(mut guard) = self.state.scan_hints.write() {
            *guard = clean;
        }
    }

    pub fn set_direct_scan_ports(&self, ports: Vec<u16>) {
        let mut clean = Vec::with_capacity(MAX_DIRECT_SCAN_PORTS);
        for port in ports {
            if port != 0 && !clean.contains(&port) {
                clean.push(port);
                if clean.len() == MAX_DIRECT_SCAN_PORTS {
                    break;
                }
            }
        }
        if clean.is_empty() {
            clean.push(DEFAULT_DIRECT_PORT);
        }
        if let Ok(mut guard) = self.state.direct_scan_ports.write() {
            *guard = clean;
        }
    }

    #[cfg(test)]
    fn trigger_tcp_beacon_scan_for_test(&self, targets: Vec<SocketAddr>) {
        let state = self.state.clone();
        tokio::spawn(async move {
            scan_tcp_beacon_targets(&state, targets, true).await;
        });
    }

    pub fn shutdown(&self) {
        self.state.stopped.store(true, Ordering::Release);
        self.state.shutdown_notify.notify_waiters();
        #[cfg(target_os = "macos")]
        {
            self.state.bonjour_stopped.store(true, Ordering::Release);
            let removed = self
                .state
                .bonjour_handle
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
            drop(removed);
        }
        let _ = self.state.cmd_tx.send(DiscoveryCmd::Shutdown);
    }
}

async fn send_beacon_to_targets(sock: &TokioUdpSocket, state: &SharedState) {
    let Some(beacon) = state.resolve_beacon().await else {
        return;
    };
    let payload = encode_beacon_bytes(&beacon);
    for target in state.all_targets() {
        let _ = sock.send_to(&payload, target).await;
    }
}

async fn send_probe_to_targets(sock: &TokioUdpSocket, state: &SharedState) {
    let Ok(payload) = serde_json::to_vec(&LanProbe::default()) else {
        return;
    };
    for target in state.all_targets() {
        let _ = sock.send_to(&payload, target).await;
    }
}

struct DirectScanPlan {
    udp_ipv4_targets: Vec<Ipv4Addr>,
    tcp_targets: Vec<SocketAddr>,
}

struct ScanProgressGuard(Arc<SharedState>);

impl Drop for ScanProgressGuard {
    fn drop(&mut self) {
        self.0.scan_in_progress.store(false, Ordering::Release);
    }
}

fn build_direct_scan_plan(
    subnets: &[(Ipv4Addr, Ipv4Addr)],
    hints: &[SocketAddr],
    ports: &[u16],
) -> DirectScanPlan {
    let local_ips: HashSet<Ipv4Addr> = subnets.iter().map(|(ip, _)| *ip).collect();
    let mut scan_ips: Vec<Ipv4Addr> = Vec::new();
    let mut seen_ips: HashSet<Ipv4Addr> = HashSet::new();
    let mut local_subnet_ips: Vec<Ipv4Addr> = Vec::new();

    // Probe exact saved/historical hint hosts first (never expand off-subnet hints into /24 sweeps).
    for &hint in hints {
        if let IpAddr::V4(v4) = hint.ip() {
            if !local_ips.contains(&v4)
                && seen_ips.insert(v4)
                && scan_ips.len() < MAX_SCAN_IPS_PER_SWEEP
            {
                scan_ips.push(v4);
            }
        }
    }

    // Only expand directly attached local LAN interface subnets within the sweep budget.
    for &(local_ip, netmask) in subnets {
        for ip in enumerate_subnet_scan_ips(local_ip, netmask) {
            if scan_ips.len() >= MAX_SCAN_IPS_PER_SWEEP {
                break;
            }
            if !local_ips.contains(&ip) {
                local_subnet_ips.push(ip);
                if seen_ips.insert(ip) {
                    scan_ips.push(ip);
                }
            }
        }
    }

    let active_ports: Vec<u16> = if ports.is_empty() {
        vec![DEFAULT_DIRECT_PORT]
    } else {
        ports.to_vec()
    };

    let mut tcp_targets: Vec<SocketAddr> = Vec::new();
    let mut seen_tcp: HashSet<SocketAddr> = HashSet::new();

    // Exact saved/historical hints are probed only at their exact saved IP:port.
    for &hint in hints {
        if hint.port() == 0 {
            continue;
        }
        if let IpAddr::V4(v4) = hint.ip() {
            if local_ips.contains(&v4) {
                continue;
            }
        }
        if seen_tcp.insert(hint) {
            tcp_targets.push(hint);
        }
    }

    // Directly attached local LAN subnet hosts are probed across active_ports.
    for &ip in &local_subnet_ips {
        for &port in &active_ports {
            if port == 0 {
                continue;
            }
            let addr = SocketAddr::new(IpAddr::V4(ip), port);
            if seen_tcp.insert(addr) {
                tcp_targets.push(addr);
            }
        }
    }

    DirectScanPlan {
        udp_ipv4_targets: scan_ips,
        tcp_targets,
    }
}

async fn sweep_udp_discover_probes(
    sock: &TokioUdpSocket,
    state: &SharedState,
    targets: &[Ipv4Addr],
    allow_when_paused: bool,
) {
    if targets.is_empty()
        || state.stopped.load(Ordering::Acquire)
        || (!allow_when_paused && state.background_scan_paused.load(Ordering::Acquire))
    {
        return;
    }
    if !sock.local_addr().map(|a| a.is_ipv4()).unwrap_or(false) {
        return;
    }
    let Ok(payload) = serde_json::to_vec(&LanProbe::default()) else {
        return;
    };
    for (idx, &ip) in targets.iter().enumerate() {
        if state.stopped.load(Ordering::Acquire)
            || (!allow_when_paused && state.background_scan_paused.load(Ordering::Acquire))
        {
            break;
        }
        let target = SocketAddr::new(IpAddr::V4(ip), state.discovery_port);
        let _ = sock.send_to(&payload, target).await;
        if (idx + 1) % UDP_PROBE_BATCH_SIZE == 0 && idx + 1 < targets.len() {
            tokio::select! {
                () = state.wait_shutdown() => break,
                () = tokio::time::sleep(Duration::from_millis(UDP_PROBE_BATCH_DELAY_MS)) => {}
            }
        }
    }
}

fn find_http_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

fn parse_http_200_header(header_bytes: &[u8]) -> Option<Option<usize>> {
    let header_str = std::str::from_utf8(header_bytes).ok()?;
    let mut lines = header_str.split("\r\n");
    let status_line = lines.next()?;
    let mut parts = status_line.split_ascii_whitespace();
    let proto = parts.next()?;
    let code = parts.next()?;
    if !proto.starts_with("HTTP/1.") || code != "200" {
        return None;
    }
    let mut content_length = None;
    for line in lines {
        if let Some((name, val)) = line.split_once(':') {
            if name.trim().eq_ignore_ascii_case("content-length") {
                if let Ok(len) = val.trim().parse::<usize>() {
                    content_length = Some(len);
                }
            }
        }
    }
    Some(content_length)
}

fn extract_http_200_beacon(buf: &[u8], eof_reached: bool) -> Option<LanBeacon> {
    let hdr_end = find_http_header_end(buf)?;
    let content_length = parse_http_200_header(&buf[..hdr_end])?;
    let body = &buf[hdr_end + 4..];
    let slice = match content_length {
        Some(len) => {
            if body.len() < len {
                if !eof_reached {
                    return None;
                }
                body
            } else {
                &body[..len]
            }
        }
        None => {
            if !eof_reached {
                return None;
            }
            body
        }
    };
    let beacon: LanBeacon = serde_json::from_slice(slice).ok()?;
    if beacon.proto != PROTOCOL_VERSION {
        return None;
    }
    Some(beacon)
}

async fn probe_single_tcp_beacon(addr: SocketAddr) -> Option<LanBeacon> {
    let mut stream = tokio::time::timeout(
        Duration::from_millis(TCP_CONNECT_TIMEOUT_MS),
        TcpStream::connect(addr),
    )
    .await
    .ok()?
    .ok()?;
    let _ = stream.set_nodelay(true);

    let req = format!("GET /iwr-beacon HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
    let deadline =
        tokio::time::Instant::now() + Duration::from_millis(TCP_HTTP_TOTAL_TIMEOUT_MS);

    tokio::time::timeout_at(deadline, async {
        stream.write_all(req.as_bytes()).await.ok()?;
        let mut buf = Vec::with_capacity(1024);
        let mut chunk = [0u8; 1024];
        while buf.len() < MAX_HTTP_BEACON_RESPONSE_BYTES {
            let max_read = (MAX_HTTP_BEACON_RESPONSE_BYTES - buf.len()).min(chunk.len());
            match stream.read(&mut chunk[..max_read]).await {
                Ok(0) => return extract_http_200_beacon(&buf, true),
                Ok(n) => {
                    buf.extend_from_slice(&chunk[..n]);
                    if let Some(beacon) = extract_http_200_beacon(&buf, false) {
                        return Some(beacon);
                    }
                }
                Err(_) => return extract_http_200_beacon(&buf, true),
            }
        }
        extract_http_200_beacon(&buf, true)
    })
    .await
    .ok()
    .flatten()
}

async fn scan_tcp_beacon_targets(
    state: &Arc<SharedState>,
    targets: Vec<SocketAddr>,
    allow_when_paused: bool,
) {
    if targets.is_empty()
        || state.stopped.load(Ordering::Acquire)
        || (!allow_when_paused && state.background_scan_paused.load(Ordering::Acquire))
    {
        return;
    }
    let sem = Arc::new(Semaphore::new(TCP_SCAN_CONCURRENCY));
    let mut join_set = tokio::task::JoinSet::new();

    for addr in targets {
        if !allow_when_paused && state.background_scan_paused.load(Ordering::Acquire) {
            break;
        }
        let permit = tokio::select! {
            () = state.wait_shutdown() => {
                join_set.abort_all();
                return;
            }
            res = sem.clone().acquire_owned() => {
                let Ok(p) = res else { break };
                p
            }
        };
        if !allow_when_paused && state.background_scan_paused.load(Ordering::Acquire) {
            drop(permit);
            break;
        }
        let task_state = state.clone();
        join_set.spawn(async move {
            let _permit = permit;
            tokio::select! {
                () = task_state.wait_shutdown() => {}
                maybe_beacon = probe_single_tcp_beacon(addr) => {
                    if let Some(beacon) = maybe_beacon {
                        task_state.record_beacon(
                            ObservedBeacon {
                                fingerprint: beacon.fingerprint,
                                name: beacon.name,
                                platform: beacon.platform,
                                port: beacon.port,
                                raw_addrs: beacon.addrs,
                                raw_mac: beacon.mac,
                            },
                            addr,
                        );
                    }
                }
            }
        });
    }

    loop {
        tokio::select! {
            () = state.wait_shutdown() => {
                join_set.abort_all();
                break;
            }
            res = join_set.join_next() => {
                if res.is_none() {
                    break;
                }
            }
        }
    }
}

async fn run_direct_intranet_scan_once(
    sock: &TokioUdpSocket,
    state: &Arc<SharedState>,
    allow_when_paused: bool,
) {
    if !allow_when_paused && state.background_scan_paused.load(Ordering::Acquire) {
        return;
    }
    #[cfg(test)]
    state.direct_scan_runs.fetch_add(1, Ordering::AcqRel);

    let subnets = state
        .discovered_subnets
        .read()
        .map(|g| g.clone())
        .unwrap_or_default();
    let hints = state
        .scan_hints
        .read()
        .map(|g| g.clone())
        .unwrap_or_default();
    let ports = state
        .direct_scan_ports
        .read()
        .map(|g| g.clone())
        .unwrap_or_else(|_| vec![DEFAULT_DIRECT_PORT]);

    let plan = build_direct_scan_plan(&subnets, &hints, &ports);
    tokio::join!(
        sweep_udp_discover_probes(sock, state, &plan.udp_ipv4_targets, allow_when_paused),
        scan_tcp_beacon_targets(state, plan.tcp_targets, allow_when_paused),
    );
}

fn trigger_direct_intranet_scan(
    sock: Arc<TokioUdpSocket>,
    state: Arc<SharedState>,
    is_manual: bool,
) {
    if state.stopped.load(Ordering::Acquire) {
        return;
    }
    if !is_manual && state.background_scan_paused.load(Ordering::Acquire) {
        return;
    }
    if state
        .scan_in_progress
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        if is_manual {
            state.manual_rescan_requested.store(true, Ordering::Release);
        }
        state.rescan_requested.store(true, Ordering::Release);
        return;
    }

    tokio::spawn(async move {
        let mut allow_when_paused = is_manual;
        loop {
            let guard = ScanProgressGuard(state.clone());
            state.rescan_requested.store(false, Ordering::Release);
            state
                .manual_rescan_requested
                .store(false, Ordering::Release);
            if state.stopped.load(Ordering::Acquire) {
                break;
            }
            if allow_when_paused || !state.background_scan_paused.load(Ordering::Acquire) {
                run_direct_intranet_scan_once(&sock, &state, allow_when_paused).await;
            }
            let manual_rescan = state
                .manual_rescan_requested
                .swap(false, Ordering::AcqRel);
            let rescan = !state.stopped.load(Ordering::Acquire)
                && state.rescan_requested.swap(false, Ordering::AcqRel);
            drop(guard);
            let pending_manual =
                manual_rescan || state.manual_rescan_requested.load(Ordering::Acquire);
            let should_rescan = (rescan
                || (!state.stopped.load(Ordering::Acquire)
                    && state.rescan_requested.load(Ordering::Acquire)))
                && (pending_manual || !state.background_scan_paused.load(Ordering::Acquire));
            if should_rescan
                && state
                    .scan_in_progress
                    .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
            {
                allow_when_paused = pending_manual;
                continue;
            }
            break;
        }
    });
}

#[cfg(target_os = "macos")]
mod dns_sd_ffi {
    pub type DNSServiceRef = *mut std::ffi::c_void;
    pub type DNSServiceFlags = u32;
    pub type DNSServiceErrorType = i32;

    extern "C" {
        pub fn DNSServiceRegister(
            sd_ref: *mut DNSServiceRef,
            flags: DNSServiceFlags,
            interface_index: u32,
            name: *const std::ffi::c_char,
            regtype: *const std::ffi::c_char,
            domain: *const std::ffi::c_char,
            host: *const std::ffi::c_char,
            port: u16,
            txt_len: u16,
            txt_record: *const std::ffi::c_void,
            call_back: Option<unsafe extern "C" fn()>,
            context: *mut std::ffi::c_void,
        ) -> DNSServiceErrorType;
        pub fn DNSServiceRefDeallocate(sd_ref: DNSServiceRef);
    }
}

#[cfg(target_os = "macos")]
struct DnsSdHandle(dns_sd_ffi::DNSServiceRef);

// SAFETY: `DNSServiceRef` is an opaque handle to an `mDNSResponder` IPC connection.
// Calling `DNSServiceRefDeallocate` from any thread (serialized via `Mutex` so it is
// deallocated exactly once, with `call_back: None`) is thread-safe.
#[cfg(target_os = "macos")]
unsafe impl Send for DnsSdHandle {}

#[cfg(target_os = "macos")]
impl Drop for DnsSdHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` is a valid non-null `DNSServiceRef` returned by
            // `DNSServiceRegister` and owned exclusively by this `DnsSdHandle`.
            unsafe {
                dns_sd_ffi::DNSServiceRefDeallocate(self.0);
            }
            self.0 = std::ptr::null_mut();
        }
    }
}

#[cfg(target_os = "macos")]
fn encode_bonjour_txt_record(entries: &[&str]) -> Vec<u8> {
    let mut out = Vec::new();
    for entry in entries {
        let clamped = truncate_utf8(entry, 255);
        let bytes = clamped.as_bytes();
        let len = bytes.len().min(255) as u8;
        out.push(len);
        out.extend_from_slice(&bytes[..usize::from(len)]);
    }
    out
}

#[cfg(target_os = "macos")]
#[derive(Debug, Clone, PartialEq, Eq)]
struct BonjourRegistration {
    service_name: String,
    fingerprint: String,
    name: String,
    port: u16,
}

#[cfg(target_os = "macos")]
struct BonjourAdvertiser {
    enabled: bool,
    handle: Arc<Mutex<Option<(BonjourRegistration, DnsSdHandle)>>>,
    stopped: Arc<AtomicBool>,
}

#[cfg(target_os = "macos")]
impl BonjourAdvertiser {
    fn new(enabled: bool, state: &Arc<SharedState>) -> Self {
        Self {
            enabled,
            handle: state.bonjour_handle.clone(),
            stopped: state.bonjour_stopped.clone(),
        }
    }

    fn stop(&mut self) {
        let removed = self
            .handle
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        drop(removed);
    }

    fn sync_from_state(&mut self, state: &SharedState) {
        if !self.enabled || self.stopped.load(Ordering::Acquire) {
            return;
        }
        let identity = state.beacon.read().ok().and_then(|g| g.clone());
        self.sync(identity.as_ref());
    }

    fn sync(&mut self, identity: Option<&BeaconIdentity>) {
        if !self.enabled || self.stopped.load(Ordering::Acquire) {
            self.stop();
            return;
        }

        let desired = identity.and_then(|id| {
            let fp = id.fingerprint.trim().to_ascii_lowercase();
            if fp.is_empty() {
                return None;
            }
            let port = if id.port == 0 {
                DEFAULT_DIRECT_PORT
            } else {
                id.port
            };
            let clean_name = truncate_utf8(&id.name, 63);
            let service_name = if clean_name.is_empty() {
                format!("iwRemote-{fp}")
            } else {
                clean_name.clone()
            };
            let txt_name = if clean_name.is_empty() {
                fp.clone()
            } else {
                clean_name
            };
            Some(BonjourRegistration {
                service_name,
                fingerprint: fp,
                name: txt_name,
                port,
            })
        });

        {
            let guard = self.handle.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((ref current_reg, _)) = *guard {
                if desired.as_ref() == Some(current_reg) {
                    return;
                }
            } else if desired.is_none() {
                return;
            }
        }

        self.stop();

        if let Some(reg) = desired {
            let fp_txt = format!("fp={}", reg.fingerprint);
            let name_txt = format!("name={}", reg.name);
            let proto_txt = format!("proto={PROTOCOL_VERSION}");
            let txt_bytes =
                encode_bonjour_txt_record(&[&fp_txt, &name_txt, "platform=macos", &proto_txt]);
            let clean_service_name = reg.service_name.replace('\0', "");
            if let Ok(c_name) = std::ffi::CString::new(clean_service_name) {
                let mut sd_ref: dns_sd_ffi::DNSServiceRef = std::ptr::null_mut();
                // SAFETY:
                // - `sd_ref` is stack-allocated and initialized to null.
                // - `c_name`, `c"_iwremote._tcp"`, and `c"local"` are valid NUL-terminated C strings.
                // - `txt_bytes` is a valid RFC 6763 TXT buffer that stays alive for this synchronous call.
                // - `call_back` is `None` (`NULL`), so `mDNSResponder` retains no callback or `context`.
                let err = unsafe {
                    dns_sd_ffi::DNSServiceRegister(
                        &mut sd_ref,
                        0,
                        0,
                        c_name.as_ptr(),
                        c"_iwremote._tcp".as_ptr(),
                        c"local".as_ptr(),
                        std::ptr::null(),
                        reg.port.to_be(),
                        u16::try_from(txt_bytes.len()).unwrap_or(u16::MAX),
                        txt_bytes.as_ptr().cast::<std::ffi::c_void>(),
                        None,
                        std::ptr::null_mut(),
                    )
                };
                if err == 0 && !sd_ref.is_null() {
                    let dns_handle = DnsSdHandle(sd_ref);
                    if !self.stopped.load(Ordering::Acquire) {
                        let mut guard = self.handle.lock().unwrap_or_else(|e| e.into_inner());
                        *guard = Some((reg, dns_handle));
                    }
                }
            }
        }
    }
}

#[cfg(target_os = "macos")]
impl Drop for BonjourAdvertiser {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(not(target_os = "macos"))]
struct BonjourAdvertiser;

#[cfg(not(target_os = "macos"))]
impl BonjourAdvertiser {
    fn new(_enabled: bool, _state: &Arc<SharedState>) -> Self {
        Self
    }

    fn sync_from_state(&mut self, _state: &SharedState) {}

    fn stop(&mut self) {}
}

async fn refresh_network_interfaces(
    sock: &TokioUdpSocket,
    multicast_group_v4: Option<Ipv4Addr>,
    joined_ifaces: &mut HashSet<Ipv4Addr>,
    state: &SharedState,
) {
    let info = tokio::task::spawn_blocking(enumerate_interface_info)
        .await
        .unwrap_or_default();
    {
        let mut guard = state.cached_ips.write().unwrap_or_else(|e| e.into_inner());
        guard.ips = info.ips.clone();
        guard.fetched_at_ms = now_epoch_ms().max(1);
    }

    if state.enable_auto_network_discovery {
        let mut bcast_targets = Vec::with_capacity(info.subnet_broadcasts.len());
        for &bcast_ip in &info.subnet_broadcasts {
            let addr = SocketAddr::new(IpAddr::V4(bcast_ip), state.discovery_port);
            if !bcast_targets.contains(&addr) {
                bcast_targets.push(addr);
            }
        }
        if let Ok(mut guard) = state.discovered_subnet_broadcasts.write() {
            *guard = bcast_targets;
        }
        if let Ok(mut guard) = state.discovered_subnets.write() {
            *guard = info.subnets;
        }
    }

    let Some(group) = multicast_group_v4 else {
        return;
    };

    let active_rfc1918_v4: HashSet<Ipv4Addr> = info
        .ips
        .into_iter()
        .filter_map(|ip| match ip {
            IpAddr::V4(v4) if is_rfc1918_ipv4(v4) => Some(v4),
            _ => None,
        })
        .collect();

    // Leave multicast group on vanished interfaces so reconnecting later re-joins cleanly.
    let stale: Vec<Ipv4Addr> = joined_ifaces
        .iter()
        .copied()
        .filter(|ip| !active_rfc1918_v4.contains(ip))
        .collect();
    for old_ip in stale {
        let _ = sock.leave_multicast_v4(group, old_ip);
        joined_ifaces.remove(&old_ip);
    }

    // Re-join on every active RFC1918 IPv4 interface (recovers both new NICs and bounced Wi-Fi links).
    let _ = sock.join_multicast_v4(group, Ipv4Addr::UNSPECIFIED);
    for iface in active_rfc1918_v4 {
        if sock.join_multicast_v4(group, iface).is_ok() {
            joined_ifaces.insert(iface);
        }
    }
}

async fn run_discovery_loop(
    sock: TokioUdpSocket,
    state: Arc<SharedState>,
    mut cmd_rx: mpsc::UnboundedReceiver<DiscoveryCmd>,
    beacon_interval_ms: u64,
    enable_bonjour: bool,
) {
    let sock = Arc::new(sock);
    let multicast_group_v4 = state.multicast_target.and_then(|sa| match sa.ip() {
        IpAddr::V4(v4) => Some(v4),
        IpAddr::V6(_) => None,
    });
    let mut joined_multicast_ifaces: HashSet<Ipv4Addr> = HashSet::new();
    let mut bonjour = BonjourAdvertiser::new(enable_bonjour, &state);

    if multicast_group_v4.is_some() || state.enable_auto_network_discovery {
        refresh_network_interfaces(
            &sock,
            multicast_group_v4,
            &mut joined_multicast_ifaces,
            &state,
        )
        .await;
    } else {
        let needs_initial_warm = state
            .beacon
            .read()
            .ok()
            .and_then(|g| g.as_ref().map(|b| b.addrs.is_empty()))
            .unwrap_or(false);
        if needs_initial_warm {
            let ips = tokio::task::spawn_blocking(enumerate_host_ips)
                .await
                .unwrap_or_default();
            let mut guard = state.cached_ips.write().unwrap_or_else(|e| e.into_inner());
            guard.ips = ips;
            guard.fetched_at_ms = now_epoch_ms().max(1);
        }
    }

    bonjour.sync_from_state(&state);
    send_beacon_to_targets(&sock, &state).await;
    send_probe_to_targets(&sock, &state).await;
    if state.enable_auto_network_discovery && !state.background_scan_paused.load(Ordering::Acquire) {
        trigger_direct_intranet_scan(sock.clone(), state.clone(), false);
    }

    let sweep_ms = (state.peer_ttl_ms / 2).clamp(50, 2_000);
    let mut beacon_tick = tokio::time::interval(Duration::from_millis(beacon_interval_ms));
    beacon_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    beacon_tick.tick().await;

    let mut sweep_tick = tokio::time::interval(Duration::from_millis(sweep_ms));
    sweep_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    sweep_tick.tick().await;

    let mut iface_refresh_tick =
        tokio::time::interval(Duration::from_secs(MULTICAST_REJOIN_INTERVAL_SECS));
    iface_refresh_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    iface_refresh_tick.tick().await;

    let mut direct_scan_tick =
        tokio::time::interval(Duration::from_secs(DIRECT_SCAN_INTERVAL_SECS));
    direct_scan_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    direct_scan_tick.tick().await;

    let mut buf = [0u8; MAX_PACKET_BYTES];

    loop {
        tokio::select! {
            cmd = cmd_rx.recv() => {
                match cmd {
                    Some(DiscoveryCmd::ProbeNow) => {
                        send_probe_to_targets(&sock, &state).await;
                        if state.enable_auto_network_discovery {
                            trigger_direct_intranet_scan(sock.clone(), state.clone(), true);
                        }
                    }
                    Some(DiscoveryCmd::AnnounceNow) => {
                        bonjour.sync_from_state(&state);
                        send_beacon_to_targets(&sock, &state).await;
                    }
                    Some(DiscoveryCmd::Shutdown) | None => break,
                }
            }
            recv_res = sock.recv_from(&mut buf) => {
                let Ok((len, src_addr)) = recv_res else {
                    continue;
                };
                if len == 0 || len > MAX_PACKET_BYTES {
                    continue;
                }
                let Ok(packet) = serde_json::from_slice::<IncomingLanPacket>(&buf[..len]) else {
                    continue;
                };
                match packet {
                    IncomingLanPacket::Discover { proto } if proto == PROTOCOL_VERSION => {
                        if let Some(beacon) = state.resolve_beacon().await {
                            let reply = encode_beacon_bytes(&beacon);
                            let _ = sock.send_to(&reply, src_addr).await;
                        }
                    }
                    IncomingLanPacket::Beacon {
                        proto,
                        fingerprint,
                        name,
                        platform,
                        port,
                        addrs,
                        mac,
                    } if proto == PROTOCOL_VERSION => {
                        state.record_beacon(
                            ObservedBeacon {
                                fingerprint,
                                name,
                                platform,
                                port,
                                raw_addrs: addrs,
                                raw_mac: mac,
                            },
                            src_addr,
                        );
                    }
                    _ => {}
                }
            }
            _ = beacon_tick.tick() => {
                bonjour.sync_from_state(&state);
                send_beacon_to_targets(&sock, &state).await;
                if state.enable_auto_network_discovery {
                    send_probe_to_targets(&sock, &state).await;
                }
            }
            _ = direct_scan_tick.tick(), if state.enable_auto_network_discovery => {
                if !state.background_scan_paused.load(Ordering::Acquire) {
                    trigger_direct_intranet_scan(sock.clone(), state.clone(), false);
                }
            }
            _ = iface_refresh_tick.tick(), if multicast_group_v4.is_some() || state.enable_auto_network_discovery => {
                refresh_network_interfaces(
                    &sock,
                    multicast_group_v4,
                    &mut joined_multicast_ifaces,
                    &state,
                )
                .await;
            }
            _ = sweep_tick.tick() => {
                let (snapshot, changed) = state.snapshot_and_prune(now_epoch_ms());
                if changed {
                    let _ = state.events_tx.send(snapshot);
                }
            }
        }
    }

    state.stopped.store(true, Ordering::Release);
    state.shutdown_notify.notify_waiters();
    bonjour.stop();
}

pub fn encode_beacon_bytes(beacon: &LanBeacon) -> Vec<u8> {
    let mut candidate = beacon.clone();
    candidate.name = truncate_utf8(&candidate.name, 64);
    candidate.mac = candidate.mac.as_deref().and_then(normalize_mac_addr);
    if candidate.addrs.is_empty() {
        let port = if candidate.port == 0 {
            DEFAULT_DIRECT_PORT
        } else {
            candidate.port
        };
        candidate.addrs.push(format!("127.0.0.1:{port}"));
    }

    loop {
        let bytes = serde_json::to_vec(&candidate).unwrap_or_default();
        if bytes.len() <= MAX_BEACON_BYTES {
            return bytes;
        }
        if candidate.addrs.len() > 1 {
            candidate.addrs.pop();
            continue;
        }
        if candidate.name.len() > 8 {
            let next_len = candidate.name.len() / 2;
            candidate.name = truncate_utf8(&candidate.name, next_len);
            continue;
        }
        if candidate.mac.is_some() {
            candidate.mac = None;
            continue;
        }
        return bytes;
    }
}

#[derive(Debug, Default)]
struct InterfaceDiscoveryInfo {
    ips: Vec<IpAddr>,
    subnet_broadcasts: Vec<Ipv4Addr>,
    subnets: Vec<(Ipv4Addr, Ipv4Addr)>,
}

fn contiguous_mask_prefix(netmask: Ipv4Addr) -> Option<u32> {
    let mask_u32 = u32::from(netmask);
    let prefix_len = mask_u32.leading_ones();
    if prefix_len == 0 {
        return None;
    }
    let expected_mask = u32::MAX << (32 - prefix_len);
    (mask_u32 == expected_mask).then_some(prefix_len)
}

pub fn enumerate_subnet_scan_ips(local_ip: Ipv4Addr, netmask: Ipv4Addr) -> Vec<Ipv4Addr> {
    if !is_rfc1918_ipv4(local_ip) {
        return Vec::new();
    }
    let prefix_len = contiguous_mask_prefix(netmask).unwrap_or(24);
    if prefix_len >= 31 {
        return Vec::new();
    }
    let effective_prefix = prefix_len.max(24);
    let effective_mask = u32::MAX << (32 - effective_prefix);
    let ip_u32 = u32::from(local_ip);
    let network = ip_u32 & effective_mask;
    let broadcast = network | !effective_mask;

    let mut ips = Vec::with_capacity(usize::try_from(broadcast.saturating_sub(network)).unwrap_or(0));
    let mut addr = network.saturating_add(1);
    while addr < broadcast {
        if addr != ip_u32 {
            ips.push(Ipv4Addr::from(addr));
        }
        addr = addr.saturating_add(1);
    }
    ips
}

pub fn compute_subnet_broadcast(ip: Ipv4Addr, netmask: Ipv4Addr) -> Option<Ipv4Addr> {
    if !is_rfc1918_ipv4(ip) {
        return None;
    }
    let prefix_len = contiguous_mask_prefix(netmask)?;
    if !(16..31).contains(&prefix_len) {
        return None;
    }
    let mask_u32 = u32::from(netmask);
    let bcast = Ipv4Addr::from(u32::from(ip) | !mask_u32);
    if bcast == Ipv4Addr::BROADCAST || bcast == ip {
        return None;
    }
    Some(bcast)
}

#[cfg(unix)]
struct IfAddrsGuard(*mut libc::ifaddrs);

#[cfg(unix)]
impl Drop for IfAddrsGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` was allocated by `libc::getifaddrs` and has not been freed yet.
            unsafe { libc::freeifaddrs(self.0) };
        }
    }
}

#[cfg(unix)]
unsafe fn read_sockaddr_ipv4(sa_ptr: *const libc::sockaddr, is_netmask: bool) -> Option<Ipv4Addr> {
    if sa_ptr.is_null() {
        return None;
    }
    #[cfg(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd",
        target_os = "dragonfly"
    ))]
    {
        let sa = unsafe { std::ptr::read_unaligned(sa_ptr) };
        let family = i32::from(sa.sa_family);
        let len = usize::from(sa.sa_len);
        if is_netmask {
            // BSD/macOS getifaddrs may return compressed netmask sockaddrs where
            // trailing zero octets are omitted and sa_family can be AF_UNSPEC (0).
            if family != 0 && family != libc::AF_INET {
                return None;
            }
            if len == 0 {
                if family != libc::AF_INET {
                    return None;
                }
                let sin = unsafe { std::ptr::read_unaligned(sa_ptr.cast::<libc::sockaddr_in>()) };
                return Some(Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr)));
            }
            if len <= 4 {
                return Some(Ipv4Addr::UNSPECIFIED);
            }
            let copy_len = len.saturating_sub(4).min(4);
            let mut octets = [0u8; 4];
            let base = sa_ptr.cast::<u8>();
            // SAFETY: kernel/libc guarantees at least `sa.sa_len` readable bytes from `sa_ptr`.
            unsafe {
                std::ptr::copy_nonoverlapping(base.add(4), octets.as_mut_ptr(), copy_len);
            }
            return Some(Ipv4Addr::from(octets));
        }
        if family != libc::AF_INET || (len != 0 && len < std::mem::size_of::<libc::sockaddr_in>()) {
            return None;
        }
        let sin = unsafe { std::ptr::read_unaligned(sa_ptr.cast::<libc::sockaddr_in>()) };
        Some(Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr)))
    }

    #[cfg(not(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd",
        target_os = "dragonfly"
    )))]
    {
        let _ = is_netmask;
        let sa = unsafe { std::ptr::read_unaligned(sa_ptr) };
        if i32::from(sa.sa_family) != libc::AF_INET {
            return None;
        }
        let sin = unsafe { std::ptr::read_unaligned(sa_ptr.cast::<libc::sockaddr_in>()) };
        Some(Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr)))
    }
}

pub fn is_noisy_interface_name(name: &str) -> bool {
    const NOISY_PREFIXES: &[&str] = &[
        "lo", "awdl", "llw", "anpi", "ap", "p2p", "bridge", "gif", "stf", "xhc", "vmenet",
        "vmnet", "vboxnet", "docker", "veth", "br-", "virbr", "cali", "flannel", "cni",
    ];
    let lower = name.trim().to_ascii_lowercase();
    NOISY_PREFIXES
        .iter()
        .any(|prefix| lower.starts_with(prefix))
}

#[cfg(unix)]
fn enumerate_unix_interfaces() -> InterfaceDiscoveryInfo {
    let mut info = InterfaceDiscoveryInfo::default();
    let mut head: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: `head` is a valid out-pointer for `libc::getifaddrs`.
    let rc = unsafe { libc::getifaddrs(&mut head) };
    if rc != 0 || head.is_null() {
        return info;
    }
    let _guard = IfAddrsGuard(head);

    let mut cur = head;
    while !cur.is_null() {
        // SAFETY: `cur` is a non-null node in the linked list owned by `_guard`.
        let ifa = unsafe { &*cur };
        cur = ifa.ifa_next;

        let flags = ifa.ifa_flags;
        let is_up = (flags & (libc::IFF_UP as libc::c_uint)) != 0;
        let is_loopback = (flags & (libc::IFF_LOOPBACK as libc::c_uint)) != 0;
        if !is_up || is_loopback || ifa.ifa_addr.is_null() || ifa.ifa_name.is_null() {
            continue;
        }

        // SAFETY: `ifa.ifa_name` was checked non-null and is a NUL-terminated C string owned by `_guard`.
        let if_name = unsafe { std::ffi::CStr::from_ptr(ifa.ifa_name) }.to_string_lossy();
        if is_noisy_interface_name(&if_name) {
            continue;
        }

        // Collect ONLY IPv4 (AF_INET) addresses and IPv4 subnet broadcasts from getifaddrs.
        // Raw AF_INET6 enumeration lacks IN6_IFF_DEPRECATED / IN6_IFF_TEMPORARY filtering on macOS
        // and would leak rotated RFC 8981 temporary privacy addresses and Thread/HomePod ULAs.
        // SAFETY: `ifa.ifa_addr` was checked non-null and belongs to `_guard`.
        if let Some(v4) = unsafe { read_sockaddr_ipv4(ifa.ifa_addr, false) } {
            push_unique_ip(&mut info.ips, IpAddr::V4(v4));
            let raw_mask = if !ifa.ifa_netmask.is_null() {
                // SAFETY: `ifa.ifa_netmask` was checked non-null and belongs to `_guard`.
                unsafe { read_sockaddr_ipv4(ifa.ifa_netmask, true) }
            } else {
                None
            };
            if let Some(mask) = raw_mask {
                if let Some(bcast) = compute_subnet_broadcast(v4, mask) {
                    if !info.subnet_broadcasts.contains(&bcast) {
                        info.subnet_broadcasts.push(bcast);
                    }
                }
            }
            if is_rfc1918_ipv4(v4) {
                let subnet_mask = raw_mask
                    .filter(|m| contiguous_mask_prefix(*m).is_some())
                    .unwrap_or_else(|| Ipv4Addr::new(255, 255, 255, 0));
                if !info.subnets.iter().any(|(ip, _)| *ip == v4) {
                    info.subnets.push((v4, subnet_mask));
                }
            }
        }
    }
    info
}

#[cfg(not(unix))]
fn enumerate_unix_interfaces() -> InterfaceDiscoveryInfo {
    InterfaceDiscoveryInfo::default()
}

fn enumerate_interface_info() -> InterfaceDiscoveryInfo {
    let mut info = enumerate_unix_interfaces();

    const IPV4_PROBES: [&str; 8] = [
        "192.168.1.1:80",
        "192.168.0.1:80",
        "10.0.0.1:80",
        "172.16.0.1:80",
        "100.100.100.100:80",
        "100.64.0.1:80",
        "8.8.8.8:80",
        "1.1.1.1:80",
    ];
    for target in IPV4_PROBES {
        if let Ok(sock) = StdUdpSocket::bind("0.0.0.0:0") {
            if sock.connect(target).is_ok() {
                if let Ok(local) = sock.local_addr() {
                    if local.ip().is_ipv4() {
                        push_unique_ip(&mut info.ips, local.ip());
                    }
                }
            }
        }
    }

    // Only resolve local_hostname() for IPv4 if no IPv4 interfaces were found above;
    // on macOS, mDNSResponder resolves `<Host>.local` to every AAAA privacy/ULA record.
    if !info.ips.iter().any(|ip| ip.is_ipv4()) {
        if let Some(host) = local_hostname() {
            if let Ok(iter) = (host.as_str(), DEFAULT_DIRECT_PORT).to_socket_addrs() {
                for sa in iter {
                    if sa.ip().is_ipv4() {
                        push_unique_ip(&mut info.ips, sa.ip());
                    }
                }
            }
        }
    }

    // Pure IPv6-only fallback: ask the OS RFC 6724 source-address selector for a single
    // active global unicast (2000::/3) IPv6 address, never ULA (fc00::/7) or deprecated SLAACs.
    if info.ips.is_empty() {
        if let Ok(sock) = StdUdpSocket::bind("[::]:0") {
            if sock.connect("[2001:4860:4860::8888]:80").is_ok() {
                if let Ok(local) = sock.local_addr() {
                    if let IpAddr::V6(v6) = local.ip() {
                        if is_global_unicast_ipv6(v6) && !is_ipv6_ula(v6) {
                            push_unique_ip(&mut info.ips, IpAddr::V6(v6));
                        }
                    }
                }
            }
        }
    }

    info.ips.sort_by_key(|ip| (ip_priority(*ip), *ip));

    let default_mask = Ipv4Addr::new(255, 255, 255, 0);
    for ip in &info.ips {
        if let IpAddr::V4(v4) = *ip {
            if is_rfc1918_ipv4(v4) && !info.subnets.iter().any(|(existing, _)| *existing == v4) {
                info.subnets.push((v4, default_mask));
            }
        }
    }
    for &(v4, mask) in &info.subnets {
        if let Some(bcast) = compute_subnet_broadcast(v4, mask) {
            if !info.subnet_broadcasts.contains(&bcast) {
                info.subnet_broadcasts.push(bcast);
            }
        }
    }

    info
}

pub fn enumerate_host_ips() -> Vec<IpAddr> {
    enumerate_interface_info().ips
}

fn format_host_addrs_from_ips(ips: &[IpAddr], listen_port: u16) -> Vec<String> {
    let port = if listen_port == 0 {
        DEFAULT_DIRECT_PORT
    } else {
        listen_port
    };
    let mut out = Vec::new();
    for &ip in ips {
        let formatted = match ip {
            IpAddr::V4(v4) => format!("{v4}:{port}"),
            IpAddr::V6(v6) => format!("[{v6}]:{port}"),
        };
        if let Some(norm) = normalize_host_addr(&formatted, port) {
            if !out.contains(&norm) {
                out.push(norm);
            }
        }
    }
    if out.is_empty() {
        out.push(format!("127.0.0.1:{port}"));
    }
    out
}

pub fn enumerate_host_addrs(listen_port: u16) -> Vec<String> {
    let ips = enumerate_host_ips();
    format_host_addrs_from_ips(&ips, listen_port)
}

fn push_unique_ip(list: &mut Vec<IpAddr>, ip: IpAddr) {
    if is_routable_ip(ip, false) && !list.contains(&ip) {
        list.push(ip);
    }
}

fn is_routable_ip(ip: IpAddr, allow_loopback: bool) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            if v4.is_unspecified() || v4.is_multicast() || v4.is_broadcast() {
                return false;
            }
            if v4.is_loopback() {
                return allow_loopback;
            }
            let oct = v4.octets();
            !(oct[0] == 169 && oct[1] == 254)
        }
        IpAddr::V6(v6) => {
            if v6.is_unspecified() || v6.is_multicast() {
                return false;
            }
            if v6.is_loopback() {
                return allow_loopback;
            }
            !is_ipv6_link_local(v6)
        }
    }
}

fn is_ipv6_link_local(v6: Ipv6Addr) -> bool {
    (v6.segments()[0] & 0xffc0) == 0xfe80
}

pub fn is_ipv6_ula(v6: Ipv6Addr) -> bool {
    (v6.segments()[0] & 0xfe00) == 0xfc00
}

pub fn is_global_unicast_ipv6(v6: Ipv6Addr) -> bool {
    (v6.segments()[0] & 0xe000) == 0x2000
}

fn is_rfc1918_ipv4(v4: Ipv4Addr) -> bool {
    let o = v4.octets();
    (o[0] == 192 && o[1] == 168)
        || o[0] == 10
        || (o[0] == 172 && (16..=31).contains(&o[1]))
}

#[cfg(test)]
fn is_private_lan_ipv4(v4: Ipv4Addr) -> bool {
    let o = v4.octets();
    is_rfc1918_ipv4(v4) || (o[0] == 100 && (64..=127).contains(&o[1]))
}

fn ip_priority(ip: IpAddr) -> u8 {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            if o[0] == 192 && o[1] == 168 {
                0
            } else if o[0] == 10 {
                1
            } else if o[0] == 172 && (16..=31).contains(&o[1]) {
                2
            } else if o[0] == 100 && (64..=127).contains(&o[1]) {
                3
            } else {
                4
            }
        }
        IpAddr::V6(_) => 5,
    }
}

fn local_hostname() -> Option<String> {
    for key in ["COMPUTERNAME", "HOSTNAME"] {
        if let Ok(val) = std::env::var(key) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    #[cfg(unix)]
    {
        let mut buf = [0u8; 256];
        // SAFETY: `buf` is a valid mutable byte buffer and we ensure NUL termination handling.
        let rc = unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) };
        if rc == 0 {
            let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
            if let Ok(s) = std::str::from_utf8(&buf[..end]) {
                let trimmed = s.trim();
                if !trimmed.is_empty() {
                    return Some(trimmed.to_string());
                }
            }
        }
    }
    None
}

fn is_valid_fingerprint(fp: &str) -> bool {
    fp.len() == 16 && fp.bytes().all(|b| b.is_ascii_hexdigit())
}

fn truncate_utf8(s: &str, max_bytes: usize) -> String {
    let trimmed = s.trim();
    if trimmed.len() <= max_bytes {
        return trimmed.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !trimmed.is_char_boundary(end) {
        end -= 1;
    }
    trimmed[..end].to_string()
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or(Duration::ZERO)
        .as_millis() as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enumerate_host_addrs_returns_normalized_endpoints_with_port() {
        let addrs = enumerate_host_addrs(21120);
        assert!(
            !addrs.is_empty(),
            "enumerate_host_addrs must return at least one candidate or loopback fallback"
        );
        for addr in &addrs {
            assert_eq!(
                normalize_host_addr(addr, 21120).as_deref(),
                Some(addr.as_str()),
                "address {addr} must already be normalized"
            );
            assert!(
                addr.ends_with(":21120"),
                "address {addr} must carry requested listen_port"
            );
        }
    }

    #[test]
    fn encode_beacon_fits_within_512_bytes() {
        let many_addrs: Vec<String> = (1..=40)
            .map(|i| format!("192.168.1.{i}:21120"))
            .collect();
        let beacon = LanBeacon {
            t: LanBeaconTag::IwrBeacon,
            proto: PROTOCOL_VERSION,
            fingerprint: "a1b2c3d4e5f60718".to_string(),
            name: "Workstation-With-Very-Long-Hostname-For-Testing-Bounds".to_string(),
            platform: Platform::Windows,
            port: 21120,
            addrs: many_addrs,
            mac: Some("aa:bb:cc:dd:ee:ff".to_string()),
        };
        let encoded = encode_beacon_bytes(&beacon);
        assert!(!encoded.is_empty());
        assert!(
            encoded.len() <= MAX_BEACON_BYTES,
            "encoded beacon length {} exceeds {} bytes",
            encoded.len(),
            MAX_BEACON_BYTES
        );
        let decoded: LanBeacon = serde_json::from_slice(&encoded).expect("valid LanBeacon JSON");
        assert_eq!(decoded.fingerprint, "a1b2c3d4e5f60718");
        assert_eq!(decoded.mac.as_deref(), Some("AA:BB:CC:DD:EE:FF"));
        assert!(!decoded.addrs.is_empty());
    }

    #[tokio::test]
    async fn ephemeral_bind_uses_default_discovery_port_for_multicast_target() {
        let group = Ipv4Addr::from(DISCOVERY_MULTICAST_IPV4);
        let svc = LanDiscoveryService::start(LanDiscoveryOptions {
            bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
            multicast_v4: Some(group),
            broadcast_targets: Vec::new(),
            beacon_interval_ms: 60_000,
            peer_ttl_ms: 5_000,
            local_fingerprint: None,
            beacon: None,
        })
        .expect("start ephemeral discovery service");

        assert_ne!(svc.local_addr().port(), 0);
        assert_eq!(
            svc.multicast_target(),
            Some(SocketAddr::from((group, DEFAULT_DISCOVERY_PORT))),
            "ephemeral bind (port 0) must still target multicast DEFAULT_DISCOVERY_PORT (21119)"
        );
        svc.shutdown();
    }

    #[tokio::test]
    async fn occupied_port_falls_back_to_ephemeral_and_discovers_primary_instance() {
        let fp_primary = "aaaa000011112222".to_string();
        let fp_secondary = "bbbb333344445555".to_string();

        let primary = LanDiscoveryService::start(LanDiscoveryOptions {
            bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
            multicast_v4: None,
            broadcast_targets: Vec::new(),
            beacon_interval_ms: 60_000,
            peer_ttl_ms: 5_000,
            local_fingerprint: Some(fp_primary.clone()),
            beacon: Some(BeaconIdentity::new(
                fp_primary.clone(),
                "Primary-Instance",
                Platform::Windows,
                21120,
                Vec::new(), // Exercises cached non-blocking host address resolution too.
            )),
        })
        .expect("start primary instance");

        let occupied_addr = primary.local_addr();

        // Second instance requests the exact same occupied `127.0.0.1:<port>` and must fall back cleanly.
        let secondary = LanDiscoveryService::start(LanDiscoveryOptions {
            bind_addr: occupied_addr,
            multicast_v4: None,
            broadcast_targets: Vec::new(),
            beacon_interval_ms: 60_000,
            peer_ttl_ms: 5_000,
            local_fingerprint: Some(fp_secondary.clone()),
            beacon: Some(BeaconIdentity::new(
                fp_secondary.clone(),
                "Secondary-Instance",
                Platform::Windows,
                21121,
                vec!["127.0.0.1:21121".to_string()],
            )),
        })
        .expect("secondary instance must fall back on AddrInUse");

        assert_ne!(secondary.local_addr().port(), occupied_addr.port());

        let mut rx_secondary = secondary.subscribe();
        secondary.probe_now();

        let discovered = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let current = secondary.peers();
                if current.iter().any(|p| p.fingerprint == fp_primary) {
                    return current;
                }
                match tokio::time::timeout(Duration::from_millis(150), rx_secondary.recv()).await {
                    Ok(Ok(list)) if list.iter().any(|p| p.fingerprint == fp_primary) => {
                        return list;
                    }
                    _ => secondary.probe_now(),
                }
            }
        })
        .await
        .expect("secondary fallback instance discovers primary instance on probe_now()");

        assert_eq!(discovered[0].fingerprint, fp_primary);
        assert!(!discovered[0].addrs.is_empty());

        primary.shutdown();
        secondary.shutdown();
    }

    #[tokio::test]
    async fn two_ephemeral_localhost_instances_discover_deduplicate_ignore_self_and_expire() {
        let fp_a = "0102030405060708".to_string();
        let fp_b = "1112131415161718".to_string();

        let svc_a = LanDiscoveryService::start(LanDiscoveryOptions {
            bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
            multicast_v4: None,
            broadcast_targets: Vec::new(),
            beacon_interval_ms: 60_000,
            peer_ttl_ms: 220,
            local_fingerprint: Some(fp_a.clone()),
            beacon: Some(BeaconIdentity::new(
                fp_a.clone(),
                "Host-Alpha",
                Platform::Windows,
                21120,
                vec!["127.0.0.1:21120".to_string()],
            )),
        })
        .expect("start service A");

        let addr_a = svc_a.local_addr();
        assert_ne!(addr_a.port(), 0, "ephemeral UDP port must be bound");

        let svc_b = LanDiscoveryService::start(LanDiscoveryOptions {
            bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
            multicast_v4: None,
            broadcast_targets: vec![addr_a],
            beacon_interval_ms: 60_000,
            peer_ttl_ms: 220,
            local_fingerprint: Some(fp_b.clone()),
            beacon: Some(BeaconIdentity::new(
                fp_b.clone(),
                "Host-Beta",
                Platform::Macos,
                21121,
                vec!["127.0.0.1:21121".to_string()],
            )),
        })
        .expect("start service B");

        let addr_b = svc_b.local_addr();
        svc_a.add_broadcast_target(addr_b);

        let mut rx_b = svc_b.subscribe();
        let mut rx_a = svc_a.subscribe();

        // Trigger active discovery probes in both directions.
        svc_b.probe_now();
        svc_a.probe_now();

        let peers_on_b = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Some(p) = svc_b.peers().into_iter().next() {
                    return vec![p];
                }
                let list = rx_b.recv().await.expect("broadcast open");
                if !list.is_empty() {
                    return list;
                }
            }
        })
        .await
        .expect("B discovers A via unicast beacon reply");

        assert_eq!(peers_on_b.len(), 1);
        assert_eq!(peers_on_b[0].fingerprint, fp_a);
        assert_eq!(peers_on_b[0].name, "Host-Alpha");
        assert_eq!(peers_on_b[0].platform, Platform::Windows);
        assert_eq!(peers_on_b[0].port, 21120);
        assert_eq!(peers_on_b[0].addrs, vec!["127.0.0.1:21120".to_string()]);

        let peers_on_a = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Some(p) = svc_a.peers().into_iter().next() {
                    return vec![p];
                }
                let list = rx_a.recv().await.expect("broadcast open");
                if !list.is_empty() {
                    return list;
                }
            }
        })
        .await
        .expect("A discovers B via unicast beacon reply");

        assert_eq!(peers_on_a.len(), 1);
        assert_eq!(peers_on_a[0].fingerprint, fp_b);
        assert_eq!(peers_on_a[0].name, "Host-Beta");

        // Neither instance lists its own fingerprint even if it receives its own beacon.
        svc_a.add_broadcast_target(addr_a);
        svc_a.announce_now();

        // Updating Host-Alpha's beacon info updates B's entry in-place (deduplicated by fingerprint).
        svc_a.set_beacon_info(Some(BeaconIdentity::new(
            fp_a.clone(),
            "Host-Alpha-Renamed",
            Platform::Windows,
            21125,
            vec!["127.0.0.1:21125".to_string()],
        )));
        svc_b.probe_now();

        let updated_on_b = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let list = rx_b.recv().await.expect("broadcast open");
                if list.iter().any(|p| p.name == "Host-Alpha-Renamed") {
                    return list;
                }
            }
        })
        .await
        .expect("B receives updated Host-Alpha beacon");

        assert_eq!(updated_on_b.len(), 1, "peers must deduplicate by fingerprint");
        assert_eq!(updated_on_b[0].port, 21125);
        assert!(
            svc_a.peers().iter().all(|p| p.fingerprint != fp_a),
            "service A must never list its own fingerprint"
        );

        // Wait past peer_ttl_ms (220ms) without new beacons -> peers must expire cleanly.
        tokio::time::sleep(Duration::from_millis(340)).await;
        assert!(
            svc_b.peers().is_empty(),
            "expired peers past ttl_ms must be evicted"
        );

        svc_a.shutdown();
        svc_b.shutdown();
    }

    #[test]
    fn is_routable_ip_rejects_apipa_link_local_and_invalid_ranges() {
        // APIPA 169.254.0.0/16 rejected
        assert!(!is_routable_ip(IpAddr::V4(Ipv4Addr::new(169, 254, 0, 1)), true));
        assert!(!is_routable_ip(IpAddr::V4(Ipv4Addr::new(169, 254, 254, 42)), false));
        // IPv6 link-local fe80::/10 rejected
        assert!(!is_routable_ip("fe80::1".parse().unwrap(), true));
        assert!(!is_routable_ip("febf::dead:beef".parse().unwrap(), true));
        // Unspecified, multicast, broadcast rejected
        assert!(!is_routable_ip(IpAddr::V4(Ipv4Addr::UNSPECIFIED), true));
        assert!(!is_routable_ip(IpAddr::V4(Ipv4Addr::BROADCAST), true));
        assert!(!is_routable_ip(IpAddr::V4(Ipv4Addr::new(224, 0, 0, 251)), true));
        assert!(!is_routable_ip(IpAddr::V6(Ipv6Addr::UNSPECIFIED), true));
        assert!(!is_routable_ip("ff02::1".parse().unwrap(), true));
        // Loopback gated by allow_loopback
        assert!(!is_routable_ip(IpAddr::V4(Ipv4Addr::LOCALHOST), false));
        assert!(is_routable_ip(IpAddr::V4(Ipv4Addr::LOCALHOST), true));
        assert!(!is_routable_ip(IpAddr::V6(Ipv6Addr::LOCALHOST), false));
        assert!(is_routable_ip(IpAddr::V6(Ipv6Addr::LOCALHOST), true));
        // Valid private & public addresses accepted
        assert!(is_routable_ip(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 25)), false));
        assert!(is_routable_ip(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 5)), false));
        assert!(is_routable_ip(IpAddr::V4(Ipv4Addr::new(172, 16, 4, 2)), false));
        assert!(is_routable_ip(IpAddr::V4(Ipv4Addr::new(100, 64, 1, 1)), false));
        assert!(is_routable_ip(IpAddr::V4(Ipv4Addr::new(8, 8, 8, 8)), false));
        assert!(is_routable_ip("fd7a:115c:a1e0::1".parse().unwrap(), false));
        assert!(is_routable_ip("2001:4860:4860::8888".parse().unwrap(), false));
    }

    #[test]
    fn ip_priority_orders_lan_private_cgnat_public_and_ipv6() {
        let mut ips: Vec<IpAddr> = vec![
            "2001:4860:4860::8888".parse().unwrap(),
            "8.8.8.8".parse().unwrap(),
            "100.64.10.2".parse().unwrap(),
            "172.20.1.5".parse().unwrap(),
            "10.0.0.9".parse().unwrap(),
            "192.168.1.42".parse().unwrap(),
        ];
        ips.sort_by_key(|ip| ip_priority(*ip));
        let ordered: Vec<String> = ips.into_iter().map(|ip| ip.to_string()).collect();
        assert_eq!(
            ordered,
            vec![
                "192.168.1.42",
                "10.0.0.9",
                "172.20.1.5",
                "100.64.10.2",
                "8.8.8.8",
                "2001:4860:4860::8888",
            ]
        );
        // Non-RFC1918 172.32.x.x falls into public priority bucket (4).
        assert_eq!(ip_priority("172.32.0.1".parse().unwrap()), 4);
    }

    #[test]
    fn is_private_lan_ipv4_matches_rfc1918_and_cgnat_only() {
        assert!(is_private_lan_ipv4(Ipv4Addr::new(192, 168, 1, 10)));
        assert!(is_private_lan_ipv4(Ipv4Addr::new(10, 0, 0, 5)));
        assert!(is_private_lan_ipv4(Ipv4Addr::new(172, 16, 0, 1)));
        assert!(is_private_lan_ipv4(Ipv4Addr::new(172, 31, 255, 254)));
        assert!(is_private_lan_ipv4(Ipv4Addr::new(100, 64, 0, 1)));
        assert!(is_private_lan_ipv4(Ipv4Addr::new(100, 127, 255, 254)));
        assert!(!is_private_lan_ipv4(Ipv4Addr::new(172, 15, 0, 1)));
        assert!(!is_private_lan_ipv4(Ipv4Addr::new(172, 32, 0, 1)));
        assert!(!is_private_lan_ipv4(Ipv4Addr::new(127, 0, 0, 1)));
        assert!(!is_private_lan_ipv4(Ipv4Addr::new(169, 254, 1, 1)));
        assert!(!is_private_lan_ipv4(Ipv4Addr::new(8, 8, 8, 8)));
    }

    #[tokio::test]
    async fn malformed_and_wrong_proto_udp_packets_are_rejected() {
        let fp_host = "ccdd001122334455".to_string();
        let svc = LanDiscoveryService::start(LanDiscoveryOptions {
            bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
            multicast_v4: None,
            broadcast_targets: Vec::new(),
            beacon_interval_ms: 60_000,
            peer_ttl_ms: 5_000,
            local_fingerprint: Some(fp_host.clone()),
            beacon: Some(BeaconIdentity::new(
                fp_host,
                "Target-Host",
                Platform::Windows,
                21120,
                vec!["127.0.0.1:21120".to_string()],
            )),
        })
        .expect("start service");

        let sender = TokioUdpSocket::bind("127.0.0.1:0").await.expect("bind udp");
        let target = svc.local_addr();

        // Send malformed JSON, wrong protocol beacon, bad fingerprint, zero port, and wrong-proto probe.
        let bad_packets: &[&[u8]] = &[
            b"",
            b"{not-valid-json",
            br#"{"t":"iwr-beacon","proto":999,"fingerprint":"aabbccddeeff0011","name":"WrongProto","platform":"windows","port":21120,"addrs":["127.0.0.1:21120"]}"#,
            br#"{"t":"iwr-beacon","proto":3,"fingerprint":"short","name":"BadFp","platform":"windows","port":21120,"addrs":["127.0.0.1:21120"]}"#,
            br#"{"t":"iwr-beacon","proto":3,"fingerprint":"aabbccddeeff0011","name":"ZeroPort","platform":"windows","port":0,"addrs":["127.0.0.1:21120"]}"#,
            br#"{"t":"iwr-discover","proto":2}"#,
        ];
        for pkt in bad_packets {
            let _ = sender.send_to(pkt, target).await;
        }

        // Wrong-proto discover probe must NOT produce a beacon reply.
        let mut rx_buf = [0u8; 512];
        let reply = tokio::time::timeout(
            Duration::from_millis(120),
            sender.recv_from(&mut rx_buf),
        )
        .await;
        assert!(reply.is_err(), "wrong-proto probe must not receive a beacon reply");
        assert!(svc.peers().is_empty(), "malformed/wrong-proto packets must not add peers");

        // Service remains healthy and accepts a valid beacon afterward.
        let valid_beacon = br#"{"t":"iwr-beacon","proto":3,"fingerprint":"aabbccddeeff0011","name":"ValidPeer","platform":"linux","port":21122,"addrs":["127.0.0.1:21122"]}"#;
        sender.send_to(valid_beacon, target).await.unwrap();
        let mut events = svc.subscribe();
        let peers = tokio::time::timeout(Duration::from_secs(1), async {
            loop {
                let current = svc.peers();
                if !current.is_empty() {
                    return current;
                }
                if let Ok(list) = events.recv().await {
                    if !list.is_empty() {
                        return list;
                    }
                }
            }
        })
        .await
        .expect("valid beacon accepted after malformed packets");
        assert_eq!(peers.len(), 1);
        assert_eq!(peers[0].fingerprint, "aabbccddeeff0011");

        svc.shutdown();
    }

    #[tokio::test]
    async fn set_beacon_info_none_silences_probe_replies_and_announcements() {
        let fp_host = "eeff112233445566".to_string();
        let svc_host = LanDiscoveryService::start(LanDiscoveryOptions {
            bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
            multicast_v4: None,
            broadcast_targets: Vec::new(),
            beacon_interval_ms: 60_000,
            peer_ttl_ms: 5_000,
            local_fingerprint: Some(fp_host.clone()),
            beacon: Some(BeaconIdentity::new(
                fp_host.clone(),
                "Silenced-Host",
                Platform::Windows,
                21120,
                vec!["127.0.0.1:21120".to_string()],
            )),
        })
        .expect("start host");

        let probe_sock = TokioUdpSocket::bind("127.0.0.1:0").await.expect("bind probe");
        let probe_bytes = serde_json::to_vec(&LanProbe::default()).unwrap();
        let mut buf = [0u8; 512];

        // Initially host replies to discovery probes.
        probe_sock
            .send_to(&probe_bytes, svc_host.local_addr())
            .await
            .unwrap();
        let (n, _) = tokio::time::timeout(Duration::from_secs(1), probe_sock.recv_from(&mut buf))
            .await
            .expect("initial beacon reply")
            .expect("recv ok");
        let decoded: LanBeacon = serde_json::from_slice(&buf[..n]).expect("valid beacon");
        assert_eq!(decoded.fingerprint, fp_host);

        // Silence the host beacon via set_beacon_info(None).
        svc_host.set_beacon_info(None);
        svc_host.add_broadcast_target(probe_sock.local_addr().unwrap());
        svc_host.announce_now();
        probe_sock
            .send_to(&probe_bytes, svc_host.local_addr())
            .await
            .unwrap();

        let silent = tokio::time::timeout(
            Duration::from_millis(180),
            probe_sock.recv_from(&mut buf),
        )
        .await;
        assert!(
            silent.is_err(),
            "set_beacon_info(None) must silence both announce_now() and discover replies"
        );

        svc_host.shutdown();
    }

    #[test]
    fn enumerate_subnet_scan_ips_handles_cidr_ranges_clamps_wide_masks_and_excludes_self_and_non_rfc1918() {
        // /24 scans 1..=254 excluding self -> 253 hosts
        let slash24 = enumerate_subnet_scan_ips(
            Ipv4Addr::new(192, 168, 1, 50),
            Ipv4Addr::new(255, 255, 255, 0),
        );
        assert_eq!(slash24.len(), 253);
        assert!(slash24.contains(&Ipv4Addr::new(192, 168, 1, 1)));
        assert!(slash24.contains(&Ipv4Addr::new(192, 168, 1, 254)));
        assert!(!slash24.contains(&Ipv4Addr::new(192, 168, 1, 0)));
        assert!(!slash24.contains(&Ipv4Addr::new(192, 168, 1, 50)));
        assert!(!slash24.contains(&Ipv4Addr::new(192, 168, 1, 255)));

        // /16 and /8 clamp to local /24 around local_ip -> 253 hosts
        let slash16 = enumerate_subnet_scan_ips(
            Ipv4Addr::new(172, 16, 5, 10),
            Ipv4Addr::new(255, 255, 0, 0),
        );
        assert_eq!(slash16.len(), 253);
        assert!(slash16.contains(&Ipv4Addr::new(172, 16, 5, 1)));
        assert!(!slash16.contains(&Ipv4Addr::new(172, 16, 5, 10)));
        assert!(!slash16.contains(&Ipv4Addr::new(172, 16, 6, 1)));

        let slash8 = enumerate_subnet_scan_ips(
            Ipv4Addr::new(10, 20, 30, 40),
            Ipv4Addr::new(255, 0, 0, 0),
        );
        assert_eq!(slash8.len(), 253);
        assert!(slash8.contains(&Ipv4Addr::new(10, 20, 30, 1)));
        assert!(!slash8.contains(&Ipv4Addr::new(10, 20, 30, 40)));

        // /30 scans exact CIDR host range excluding self
        let slash30 = enumerate_subnet_scan_ips(
            Ipv4Addr::new(192, 168, 1, 5),
            Ipv4Addr::new(255, 255, 255, 252),
        );
        assert_eq!(slash30, vec![Ipv4Addr::new(192, 168, 1, 6)]);

        // /29 scans exact CIDR host range excluding self
        let slash29 = enumerate_subnet_scan_ips(
            Ipv4Addr::new(192, 168, 1, 9),
            Ipv4Addr::new(255, 255, 255, 248),
        );
        assert_eq!(
            slash29,
            vec![
                Ipv4Addr::new(192, 168, 1, 10),
                Ipv4Addr::new(192, 168, 1, 11),
                Ipv4Addr::new(192, 168, 1, 12),
                Ipv4Addr::new(192, 168, 1, 13),
                Ipv4Addr::new(192, 168, 1, 14),
            ]
        );

        // Non-contiguous or unspecified netmask falls back to /24
        assert_eq!(
            enumerate_subnet_scan_ips(
                Ipv4Addr::new(192, 168, 9, 20),
                Ipv4Addr::new(255, 255, 0, 255),
            )
            .len(),
            253
        );
        assert_eq!(
            enumerate_subnet_scan_ips(Ipv4Addr::new(192, 168, 9, 20), Ipv4Addr::UNSPECIFIED).len(),
            253
        );

        // /31 and /32 return empty
        assert!(enumerate_subnet_scan_ips(
            Ipv4Addr::new(192, 168, 1, 5),
            Ipv4Addr::new(255, 255, 255, 254),
        )
        .is_empty());
        assert!(enumerate_subnet_scan_ips(
            Ipv4Addr::new(192, 168, 1, 5),
            Ipv4Addr::new(255, 255, 255, 255),
        )
        .is_empty());

        // Non-RFC1918 addresses return empty
        for ip in [
            Ipv4Addr::new(100, 64, 0, 10),
            Ipv4Addr::new(8, 8, 8, 8),
            Ipv4Addr::new(127, 0, 0, 1),
            Ipv4Addr::new(169, 254, 1, 5),
            Ipv4Addr::new(172, 32, 0, 1),
        ] {
            assert!(
                enumerate_subnet_scan_ips(ip, Ipv4Addr::new(255, 255, 255, 0)).is_empty(),
                "non-RFC1918 IP {ip} must not enumerate subnet scan IPs"
            );
        }
    }

    #[tokio::test]
    async fn direct_tcp_beacon_scanner_discovers_http_host_without_udp_broadcast_or_multicast() {
        let fp_good = "1122334455667788".to_string();
        let fp_wrong_proto = "9988776655443322".to_string();

        let good_listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind good tcp listener");
        let good_addr = good_listener.local_addr().expect("good local addr");

        let bad_listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind bad tcp listener");
        let bad_addr = bad_listener.local_addr().expect("bad local addr");

        let good_fp_srv = fp_good.clone();
        let good_srv = tokio::spawn(async move {
            let (mut stream, _) = good_listener.accept().await.expect("accept good");
            let mut req = [0u8; 512];
            let n = stream.read(&mut req).await.expect("read request");
            let req_text = String::from_utf8_lossy(&req[..n]);
            assert!(
                req_text.starts_with("GET /iwr-beacon HTTP/1.1\r\n"),
                "unexpected HTTP request: {req_text}"
            );
            let body = serde_json::to_vec(&LanBeacon {
                t: LanBeaconTag::IwrBeacon,
                proto: PROTOCOL_VERSION,
                fingerprint: good_fp_srv,
                name: "Direct-HTTP-Host".to_string(),
                platform: Platform::Linux,
                port: good_addr.port(),
                addrs: vec![good_addr.to_string()],
                mac: Some("a0:b1:c2:d3:e4:f5".to_string()),
            })
            .expect("serialize beacon");
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            stream.write_all(resp.as_bytes()).await.expect("write hdr");
            stream.write_all(&body).await.expect("write body");
            let _ = stream.shutdown().await;
        });

        let bad_srv = tokio::spawn(async move {
            let (mut stream, _) = bad_listener.accept().await.expect("accept bad");
            let mut req = [0u8; 512];
            let _ = stream.read(&mut req).await;
            let body = format!(
                r#"{{"t":"iwr-beacon","proto":999,"fingerprint":"{fp_wrong_proto}","name":"WrongProto","platform":"windows","port":{},"addrs":["{bad_addr}"]}}"#,
                bad_addr.port()
            );
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.write_all(resp.as_bytes()).await;
            let _ = stream.shutdown().await;
        });

        let svc = LanDiscoveryService::start(LanDiscoveryOptions {
            bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
            multicast_v4: None,
            broadcast_targets: Vec::new(),
            beacon_interval_ms: 60_000,
            peer_ttl_ms: 5_000,
            local_fingerprint: Some("aaaa000011112222".to_string()),
            beacon: None,
        })
        .expect("start discovery service");

        let mut rx = svc.subscribe();
        svc.trigger_tcp_beacon_scan_for_test(vec![bad_addr, good_addr]);

        let peers = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let current = svc.peers();
                if !current.is_empty() {
                    return current;
                }
                if let Ok(list) = rx.recv().await {
                    if !list.is_empty() {
                        return list;
                    }
                }
            }
        })
        .await
        .expect("scanner must discover HTTP /iwr-beacon host");

        assert_eq!(peers.len(), 1);
        assert_eq!(peers[0].fingerprint, fp_good);
        assert_eq!(peers[0].name, "Direct-HTTP-Host");
        assert_eq!(peers[0].platform, Platform::Linux);
        assert_eq!(peers[0].port, good_addr.port());
        assert_eq!(peers[0].addrs, vec![good_addr.to_string()]);
        assert_eq!(peers[0].mac.as_deref(), Some("A0:B1:C2:D3:E4:F5"));

        let _ = tokio::join!(good_srv, bad_srv);
        svc.shutdown();
    }

    #[tokio::test]
    async fn lan_discovery_contains_zero_external_tailscale_or_child_process_spawns() {
        // Verify direct scan plan probes exact off-subnet hints (never expanding them into /24
        // sweeps), scans only directly attached local subnets within budget, excludes self-IP,
        // and runs cleanly in-process without external CLI calls.
        let local_subnets = vec![(
            Ipv4Addr::new(172, 16, 1, 10),
            Ipv4Addr::new(255, 255, 255, 0),
        )];
        let hints = vec![
            "100.64.0.5:21120".parse().unwrap(),
            "198.51.100.42:21121".parse().unwrap(),
            "203.0.113.10:21120".parse().unwrap(),
            "172.17.50.70:21121".parse().unwrap(),
        ];
        let plan = build_direct_scan_plan(&local_subnets, &hints, &[21120, 21121]);
        assert!(plan.udp_ipv4_targets.len() <= MAX_SCAN_IPS_PER_SWEEP);
        // Exact hint IPs are included, and NONE of their sibling /24 addresses are expanded.
        assert!(plan.udp_ipv4_targets.contains(&Ipv4Addr::new(100, 64, 0, 5)));
        assert!(!plan.udp_ipv4_targets.contains(&Ipv4Addr::new(100, 64, 0, 6)));
        assert!(plan.udp_ipv4_targets.contains(&Ipv4Addr::new(198, 51, 100, 42)));
        assert!(!plan.udp_ipv4_targets.contains(&Ipv4Addr::new(198, 51, 100, 1)));
        assert!(plan.udp_ipv4_targets.contains(&Ipv4Addr::new(203, 0, 113, 10)));
        assert!(!plan.udp_ipv4_targets.contains(&Ipv4Addr::new(203, 0, 113, 1)));
        assert!(plan.udp_ipv4_targets.contains(&Ipv4Addr::new(172, 17, 50, 70)));
        assert!(!plan.udp_ipv4_targets.contains(&Ipv4Addr::new(172, 17, 50, 1)));
        // Directly attached local subnet IS expanded (excluding self-IP).
        assert!(plan.udp_ipv4_targets.contains(&Ipv4Addr::new(172, 16, 1, 1)));
        assert!(!plan.udp_ipv4_targets.contains(&Ipv4Addr::new(172, 16, 1, 10)));
        // Exact scan hints appear first in TCP targets and off-subnet hints are probed ONLY at their exact saved IP:port.
        assert_eq!(plan.tcp_targets[..4], hints);
        assert!(
            !plan
                .tcp_targets
                .contains(&"198.51.100.42:21120".parse().unwrap()),
            "off-subnet hint must not be probed on unrelated ports"
        );
        assert!(
            !plan
                .tcp_targets
                .contains(&"172.17.50.70:21120".parse().unwrap()),
            "off-subnet RFC1918 hint must not be expanded or probed on unrelated ports"
        );
        assert!(
            !plan
                .tcp_targets
                .contains(&"172.17.50.1:21120".parse().unwrap()),
            "off-subnet RFC1918 hint must not trigger a /24 sweep"
        );

        let svc = LanDiscoveryService::start(LanDiscoveryOptions {
            bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
            multicast_v4: None,
            broadcast_targets: Vec::new(),
            beacon_interval_ms: 60_000,
            peer_ttl_ms: 5_000,
            local_fingerprint: Some("0102030405060708".to_string()),
            beacon: None,
        })
        .expect("start discovery service");

        // Hint normalization filters loopback and caps direct scan ports to 3 unique non-zero ports.
        svc.set_scan_hints(vec![
            "127.0.0.1:21120".parse().unwrap(),
            "100.64.0.5:21120".parse().unwrap(),
            "100.64.0.5:21120".parse().unwrap(),
        ]);
        assert_eq!(
            svc.state.scan_hints.read().unwrap().as_slice(),
            &["100.64.0.5:21120".parse::<SocketAddr>().unwrap()]
        );

        svc.set_direct_scan_ports(vec![0, 21120, 21121, 21120, 21122, 21123]);
        assert_eq!(
            svc.state.direct_scan_ports.read().unwrap().as_slice(),
            &[21120, 21121, 21122]
        );

        svc.probe_now();
        svc.shutdown();
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert!(svc.state.stopped.load(Ordering::Acquire));
    }

    #[tokio::test]
    async fn background_scan_pause_skips_automatic_sweeps_but_allows_manual_probe_and_resume() {
        let svc = LanDiscoveryService::start_with_flags(
            LanDiscoveryOptions {
                bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
                multicast_v4: None,
                broadcast_targets: Vec::new(),
                beacon_interval_ms: 60_000,
                peer_ttl_ms: 5_000,
                local_fingerprint: Some("0a0b0c0d0e0f1011".to_string()),
                beacon: None,
            },
            Some((true, false)),
        )
        .expect("start discovery service with auto scan enabled");

        // Wait briefly for the initial startup scan to settle, then clear subnets/hints so test scans are instant.
        tokio::time::sleep(Duration::from_millis(80)).await;
        if let Ok(mut g) = svc.state.discovered_subnets.write() {
            g.clear();
        }
        svc.set_scan_hints(Vec::new());
        while svc.state.scan_in_progress.load(Ordering::Acquire) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        // Pause background scanning (e.g., while an active remote viewing session is open).
        svc.set_background_scan_paused(true);
        assert!(svc.is_background_scan_paused());
        let runs_before = svc.state.direct_scan_runs.load(Ordering::Acquire);

        // Background trigger must be skipped while paused.
        let dummy_sock = Arc::new(
            TokioUdpSocket::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
                .await
                .expect("bind dummy udp"),
        );
        trigger_direct_intranet_scan(dummy_sock.clone(), svc.state.clone(), false);
        tokio::time::sleep(Duration::from_millis(40)).await;
        assert_eq!(
            svc.state.direct_scan_runs.load(Ordering::Acquire),
            runs_before,
            "background direct scan must not run while paused"
        );

        // Manual refresh (probe_now) must still run even while paused.
        svc.probe_now();
        tokio::time::timeout(Duration::from_secs(2), async {
            while svc.state.direct_scan_runs.load(Ordering::Acquire) <= runs_before {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("manual probe_now runs even while background scan is paused");

        while svc.state.scan_in_progress.load(Ordering::Acquire) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let runs_after_manual = svc.state.direct_scan_runs.load(Ordering::Acquire);

        // Resuming allows background scans again.
        svc.set_background_scan_paused(false);
        assert!(!svc.is_background_scan_paused());
        trigger_direct_intranet_scan(dummy_sock, svc.state.clone(), false);
        tokio::time::timeout(Duration::from_secs(2), async {
            while svc.state.direct_scan_runs.load(Ordering::Acquire) <= runs_after_manual {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("background direct scan resumes after unpausing");

        svc.shutdown();
    }

    #[test]
    fn compute_subnet_broadcast_handles_cidr_ranges_and_exclusions() {
        assert_eq!(
            compute_subnet_broadcast(
                Ipv4Addr::new(192, 168, 6, 164),
                Ipv4Addr::new(255, 255, 255, 0)
            ),
            Some(Ipv4Addr::new(192, 168, 6, 255))
        );
        assert_eq!(
            compute_subnet_broadcast(
                Ipv4Addr::new(172, 16, 5, 10),
                Ipv4Addr::new(255, 255, 240, 0)
            ),
            Some(Ipv4Addr::new(172, 16, 15, 255))
        );
        assert_eq!(
            compute_subnet_broadcast(
                Ipv4Addr::new(10, 20, 1, 2),
                Ipv4Addr::new(255, 255, 0, 0)
            ),
            Some(Ipv4Addr::new(10, 20, 255, 255))
        );

        // /31, /32, and /8 excluded
        assert_eq!(
            compute_subnet_broadcast(
                Ipv4Addr::new(192, 168, 1, 5),
                Ipv4Addr::new(255, 255, 255, 254)
            ),
            None
        );
        assert_eq!(
            compute_subnet_broadcast(
                Ipv4Addr::new(192, 168, 1, 5),
                Ipv4Addr::new(255, 255, 255, 255)
            ),
            None
        );
        assert_eq!(
            compute_subnet_broadcast(
                Ipv4Addr::new(10, 0, 0, 1),
                Ipv4Addr::new(255, 0, 0, 0)
            ),
            None
        );

        // Non-contiguous netmask, loopback, link-local, CGNAT, and public IPs excluded
        assert_eq!(
            compute_subnet_broadcast(
                Ipv4Addr::new(192, 168, 1, 5),
                Ipv4Addr::new(255, 255, 0, 255)
            ),
            None
        );
        assert_eq!(
            compute_subnet_broadcast(
                Ipv4Addr::new(127, 0, 0, 1),
                Ipv4Addr::new(255, 255, 255, 0)
            ),
            None
        );
        assert_eq!(
            compute_subnet_broadcast(
                Ipv4Addr::new(169, 254, 1, 2),
                Ipv4Addr::new(255, 255, 0, 0)
            ),
            None
        );
        assert_eq!(
            compute_subnet_broadcast(
                Ipv4Addr::new(100, 64, 1, 2),
                Ipv4Addr::new(255, 255, 255, 0)
            ),
            None
        );
        assert_eq!(
            compute_subnet_broadcast(
                Ipv4Addr::new(8, 8, 8, 8),
                Ipv4Addr::new(255, 255, 255, 0)
            ),
            None
        );
    }

    #[test]
    fn format_host_addrs_preserves_rfc1918_then_tailscale_then_others() {
        let mut ips: Vec<IpAddr> = vec![
            "fd7a:115c:a1e0::1".parse().unwrap(),
            "100.88.12.34".parse().unwrap(),
            "203.0.113.5".parse().unwrap(),
            "172.18.0.5".parse().unwrap(),
            "10.1.2.3".parse().unwrap(),
            "192.168.6.164".parse().unwrap(),
        ];
        ips.sort_by_key(|ip| ip_priority(*ip));
        let addrs = format_host_addrs_from_ips(&ips, 21120);
        assert_eq!(
            addrs,
            vec![
                "192.168.6.164:21120",
                "10.1.2.3:21120",
                "172.18.0.5:21120",
                "100.88.12.34:21120",
                "203.0.113.5:21120",
                "[fd7a:115c:a1e0::1]:21120",
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn unix_getifaddrs_enumerates_non_loopback_interfaces() {
        let info = enumerate_unix_interfaces();
        for ip in &info.ips {
            assert!(
                is_routable_ip(*ip, false),
                "getifaddrs must only emit routable non-loopback IPs, got {ip}"
            );
        }
        for bcast in &info.subnet_broadcasts {
            assert_ne!(*bcast, Ipv4Addr::BROADCAST);
            assert!(!bcast.is_loopback());
        }
        let host_ips = enumerate_host_ips();
        for ip in &info.ips {
            assert!(
                host_ips.contains(ip),
                "enumerate_host_ips must include unix interface IP {ip}"
            );
        }
    }

    #[test]
    fn shared_state_all_targets_includes_subnet_broadcasts_only_when_enabled() {
        let (events_tx, _) = broadcast::channel(4);
        let (cmd_tx, _cmd_rx) = mpsc::unbounded_channel();
        let subnet_target = SocketAddr::from(([192, 168, 6, 255], DEFAULT_DISCOVERY_PORT));
        let bcast_target = SocketAddr::from(([255, 255, 255, 255], DEFAULT_DISCOVERY_PORT));

        let make_state = |enabled: bool| SharedState {
            peers: Mutex::new(BTreeMap::new()),
            beacon: RwLock::new(None),
            cached_ips: RwLock::new(CachedHostIps {
                ips: Vec::new(),
                fetched_at_ms: 0,
            }),
            broadcast_targets: RwLock::new(vec![bcast_target]),
            discovered_subnet_broadcasts: RwLock::new(vec![subnet_target]),
            discovered_subnets: RwLock::new(Vec::new()),
            scan_hints: RwLock::new(Vec::new()),
            direct_scan_ports: RwLock::new(vec![DEFAULT_DIRECT_PORT]),
            scan_in_progress: AtomicBool::new(false),
            rescan_requested: AtomicBool::new(false),
            manual_rescan_requested: AtomicBool::new(false),
            background_scan_paused: AtomicBool::new(false),
            #[cfg(test)]
            direct_scan_runs: std::sync::atomic::AtomicU64::new(0),
            stopped: AtomicBool::new(false),
            shutdown_notify: Notify::new(),
            multicast_target: None,
            discovery_port: DEFAULT_DISCOVERY_PORT,
            enable_auto_network_discovery: enabled,
            local_fingerprint: None,
            peer_ttl_ms: 5_000,
            events_tx: events_tx.clone(),
            cmd_tx: cmd_tx.clone(),
            #[cfg(target_os = "macos")]
            bonjour_handle: Arc::new(Mutex::new(None)),
            #[cfg(target_os = "macos")]
            bonjour_stopped: Arc::new(AtomicBool::new(false)),
        };

        let disabled = make_state(false);
        assert_eq!(disabled.all_targets(), vec![bcast_target]);

        let enabled = make_state(true);
        assert_eq!(enabled.all_targets(), vec![bcast_target, subnet_target]);
    }

    #[test]
    fn is_noisy_interface_name_filters_virtual_bridges_and_allows_lan_vpn() {
        for noisy in [
            "lo", "lo0", "awdl0", "AWDL0", "llw0", "anpi0", "ap1", "p2p0", "bridge0", "Bridge1",
            "gif0", "stf0", "xhc20", "vmenet0", "vmnet1", "vboxnet0", "docker0", "veth123",
            "br-abc123", "virbr0", "cali123", "flannel.1", "cni0",
        ] {
            assert!(
                is_noisy_interface_name(noisy),
                "expected {noisy} to be filtered as noisy"
            );
        }

        for allowed in [
            "utun4",
            "en0",
            "en5",
            "eth0",
            "wlan0",
            "wl0",
            "bond0",
            "tailscale0",
            "wg0",
            "tun0",
            "tap0",
            "zt0",
        ] {
            assert!(
                !is_noisy_interface_name(allowed),
                "expected {allowed} to be allowed"
            );
        }
    }

    #[test]
    fn is_ipv6_ula_and_is_global_unicast_ipv6_classify_correctly() {
        let homepod_ula: Ipv6Addr = "fdaa:186d::1".parse().unwrap();
        let tailscale_ula: Ipv6Addr = "fd7a:115c:a1e0::1".parse().unwrap();
        let fc00_ula: Ipv6Addr = "fc00::1".parse().unwrap();
        let link_local: Ipv6Addr = "fe80::1".parse().unwrap();
        let global_unicom: Ipv6Addr = "2408:8256:3084:269e::1".parse().unwrap();
        let global_google: Ipv6Addr = "2001:4860:4860::8888".parse().unwrap();

        assert!(is_ipv6_ula(homepod_ula));
        assert!(!is_global_unicast_ipv6(homepod_ula));

        assert!(is_ipv6_ula(tailscale_ula));
        assert!(!is_global_unicast_ipv6(tailscale_ula));

        assert!(is_ipv6_ula(fc00_ula));
        assert!(!is_global_unicast_ipv6(fc00_ula));

        assert!(!is_ipv6_ula(link_local));
        assert!(!is_global_unicast_ipv6(link_local));

        assert!(!is_ipv6_ula(global_unicom));
        assert!(is_global_unicast_ipv6(global_unicom));

        assert!(!is_ipv6_ula(global_google));
        assert!(is_global_unicast_ipv6(global_google));
    }

    #[test]
    fn enumerate_host_addrs_excludes_ipv6_ula_and_slaac_spam_when_ipv4_present() {
        let addrs = enumerate_host_addrs(21120);
        assert!(!addrs.is_empty());
        for addr in &addrs {
            assert!(
                !addr.starts_with("[fdaa:")
                    && !addr.starts_with("[fd7a:")
                    && !addr.starts_with("[fc")
                    && !addr.starts_with("[fd"),
                "host addrs must never emit IPv6 ULA address: {addr}"
            );
        }
        if addrs.iter().any(|addr| !addr.starts_with('[')) {
            assert!(
                addrs.iter().all(|addr| !addr.starts_with('[')),
                "when IPv4 interfaces are active, host addrs must not include IPv6 spam: {addrs:?}"
            );
        }
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn macos_bonjour_registers_in_process_without_spawning_external_dns_sd_child() {
        let beacon_name = format!("iwRemote-NoChildTest-{}", std::process::id());
        let svc = LanDiscoveryService::start_with_flags(
            LanDiscoveryOptions {
                bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
                multicast_v4: None,
                broadcast_targets: Vec::new(),
                beacon_interval_ms: 60_000,
                peer_ttl_ms: 5_000,
                local_fingerprint: Some("a1b2c3d4e5f60718".to_string()),
                beacon: Some(BeaconIdentity::new(
                    "a1b2c3d4e5f60718",
                    &beacon_name,
                    Platform::Macos,
                    21197,
                    vec!["127.0.0.1:21197".to_string()],
                )),
            },
            Some((false, true)),
        )
        .expect("start discovery service with bonjour enabled");

        tokio::time::sleep(Duration::from_millis(250)).await;

        let pgrep = std::process::Command::new("/usr/bin/pgrep")
            .args(["-fl", "dns-sd.*iwRemote-NoChildTest-"])
            .output()
            .expect("execute /usr/bin/pgrep");
        let stdout = String::from_utf8_lossy(&pgrep.stdout).into_owned();

        svc.shutdown();
        tokio::time::sleep(Duration::from_millis(50)).await;

        assert!(
            stdout.trim().is_empty(),
            "expected zero external /usr/bin/dns-sd child processes, found:\n{stdout}"
        );
    }

    fn test_peer_state() -> SharedState {
        let (events_tx, _) = broadcast::channel(4);
        let (cmd_tx, _cmd_rx) = mpsc::unbounded_channel();
        SharedState {
            peers: Mutex::new(BTreeMap::new()),
            beacon: RwLock::new(None),
            cached_ips: RwLock::new(CachedHostIps {
                ips: Vec::new(),
                fetched_at_ms: 0,
            }),
            broadcast_targets: RwLock::new(Vec::new()),
            discovered_subnet_broadcasts: RwLock::new(Vec::new()),
            discovered_subnets: RwLock::new(Vec::new()),
            scan_hints: RwLock::new(Vec::new()),
            direct_scan_ports: RwLock::new(vec![DEFAULT_DIRECT_PORT]),
            scan_in_progress: AtomicBool::new(false),
            rescan_requested: AtomicBool::new(false),
            manual_rescan_requested: AtomicBool::new(false),
            background_scan_paused: AtomicBool::new(false),
            #[cfg(test)]
            direct_scan_runs: std::sync::atomic::AtomicU64::new(0),
            stopped: AtomicBool::new(false),
            shutdown_notify: Notify::new(),
            multicast_target: None,
            discovery_port: DEFAULT_DISCOVERY_PORT,
            enable_auto_network_discovery: false,
            local_fingerprint: None,
            peer_ttl_ms: 60_000,
            events_tx,
            cmd_tx,
            #[cfg(target_os = "macos")]
            bonjour_handle: Arc::new(Mutex::new(None)),
            #[cfg(target_os = "macos")]
            bonjour_stopped: Arc::new(AtomicBool::new(false)),
        }
    }

    #[test]
    fn beacon_routes_keep_host_order_across_nics_and_filter_reflections() {
        let state = test_peer_state();
        let record = |id: u8, src: &str, hosts: &[&str]| {
            let fingerprint = format!("{id:016x}");
            state.record_beacon(ObservedBeacon {
                fingerprint: fingerprint.clone(),
                name: "Host".into(),
                platform: Platform::Linux,
                port: 21120,
                raw_addrs: hosts.iter().map(|s| s.to_string()).collect(),
                raw_mac: None,
            }, src.parse().unwrap());
            state.peers.lock().unwrap()[&fingerprint].peer.addrs.clone()
        };
        let a = "192.168.1.20:21120";
        let b = "10.0.0.20:21120";
        let hosts = [a, b, "192.168.1.20"];
        let gateway = "192.168.1.1:21120";
        let nat = "198.51.100.8:21120";
        assert_eq!(record(1, gateway, &hosts), [a, b]);
        assert_eq!(record(1, nat, &hosts), [a, b, nat]);
        assert_eq!(record(2, gateway, &[]), [gateway]);
        assert_eq!(record(2, gateway, &hosts), [a, b]);
        assert_eq!(record(4, gateway, &["127.0.0.1:21120"]), [gateway]);
        assert_eq!(record(5, "127.0.0.1:21120", &["127.0.0.1:21120"]), ["127.0.0.1:21120"]);
        assert_eq!(record(3, b, &hosts), [b, a]);
        for sender in [a, b, a, b] {
            assert_eq!(record(3, sender, &hosts), [a, b]);
        }
    }

    #[test]
    fn shared_state_peers_is_capped_at_256_and_raw_addrs_capped_at_16() {
        let state = test_peer_state();
        // Insert 260 distinct valid peers -> map remains capped at 256, evicting oldest entries.
        let src: SocketAddr = "192.168.1.50:21120".parse().unwrap();
        for i in 0..260u32 {
            let fp = format!("{i:016x}");
            state.record_beacon(
                ObservedBeacon {
                    fingerprint: fp,
                    name: format!("Host-{i}"),
                    platform: Platform::Linux,
                    port: 21120,
                    raw_addrs: vec![format!("192.168.1.{}:21120", (i % 200) + 1)],
                    raw_mac: None,
                },
                src,
            );
            // Ensure distinct monotonic last_seen_ms on fast machines for deterministic eviction check.
            if i == 0 {
                if let Some(p) = state.peers.lock().unwrap().get_mut("0000000000000000") {
                    p.peer.last_seen_ms = 1;
                }
            }
        }
        let guard = state.peers.lock().unwrap();
        assert_eq!(guard.len(), MAX_LAN_PEERS);
        assert!(
            !guard.contains_key("0000000000000000"),
            "oldest last_seen peer must be evicted when full"
        );
        drop(guard);

        // Beacon with 30 raw_addrs (from loopback src so no prioritized direct IP is prepended)
        // caps raw_addrs processed to 16 entries.
        let loopback_src: SocketAddr = "127.0.0.1:21120".parse().unwrap();
        let many_addrs: Vec<String> = (1..=30).map(|i| format!("10.0.0.{i}:21120")).collect();
        state.record_beacon(
            ObservedBeacon {
                fingerprint: "abcdef0123456789".to_string(),
                name: "ManyAddrs".to_string(),
                platform: Platform::Linux,
                port: 21120,
                raw_addrs: many_addrs,
                raw_mac: None,
            },
            loopback_src,
        );
        let peers = state.peers.lock().unwrap();
        let many_peer = &peers.get("abcdef0123456789").expect("many-addrs peer").peer;
        assert_eq!(many_peer.addrs.len(), MAX_BEACON_RAW_ADDRS);
        assert!(!many_peer.addrs.contains(&"10.0.0.17:21120".to_string()));
    }

    #[test]
    fn mac_parsing_normalization_and_magic_packet_layout_enforce_invariants() {
        let expected_bytes = [0xAA, 0xBB, 0xCC, 0x11, 0x22, 0x33];
        for valid in [
            "aa:bb:cc:11:22:33",
            "AA:BB:CC:11:22:33",
            "aa-bb-cc-11-22-33",
            "AA-BB-CC-11-22-33",
            "aabbcc112233",
            "AABBCC112233",
            "  aa:bb:cc:11:22:33  ",
        ] {
            assert_eq!(parse_mac_bytes(valid), Some(expected_bytes), "input: {valid}");
            assert_eq!(
                normalize_mac_addr(valid).as_deref(),
                Some("AA:BB:CC:11:22:33"),
                "input: {valid}"
            );
        }

        for invalid in [
            "",
            "00:00:00:00:00:00",
            "00-00-00-00-00-00",
            "000000000000",
            "ff:ff:ff:ff:ff:ff",
            "FF:FF:FF:FF:FF:FF",
            "AA:BB-CC:11:22:33",
            "AA:BB:CC:11:22",
            "AA:BB:CC:11:22:33:44",
            "GG:BB:CC:11:22:33",
            "AABB.CC11.2233",
        ] {
            assert_eq!(parse_mac_bytes(invalid), None, "must reject {invalid}");
            assert_eq!(normalize_mac_addr(invalid), None, "must reject {invalid}");
        }

        let pkt = build_magic_packet(expected_bytes);
        assert_eq!(pkt.len(), MAGIC_PACKET_BYTES);
        assert_eq!(&pkt[..6], &[0xFF; 6]);
        for i in 0..16 {
            let start = 6 + i * 6;
            assert_eq!(&pkt[start..start + 6], &expected_bytes);
        }
    }

    #[test]
    fn resolve_wol_ipv4_target_and_send_wake_on_lan_deliver_magic_packet() {
        assert_eq!(
            resolve_wol_ipv4_target("192.168.1.50:21120"),
            Some(Ipv4Addr::new(192, 168, 1, 255))
        );
        assert_eq!(
            resolve_wol_ipv4_target("10.0.8.12"),
            Some(Ipv4Addr::new(10, 0, 8, 255))
        );
        assert_eq!(
            resolve_wol_ipv4_target("192.168.1.255"),
            Some(Ipv4Addr::new(192, 168, 1, 255))
        );
        assert_eq!(
            resolve_wol_ipv4_target("127.0.0.1:21120"),
            Some(Ipv4Addr::LOCALHOST)
        );
        assert_eq!(resolve_wol_ipv4_target("[::1]:21120"), None);
        assert_eq!(resolve_wol_ipv4_target("0.0.0.0"), None);
        assert_eq!(resolve_wol_ipv4_target("not-an-ip"), None);

        assert!(send_wake_on_lan("00:00:00:00:00:00", None, None).is_err());

        let rx = StdUdpSocket::bind("127.0.0.1:0").expect("bind loopback receiver");
        rx.set_read_timeout(Some(Duration::from_secs(1)))
            .expect("set read timeout");
        let rx_port = rx.local_addr().expect("receiver local_addr").port();

        let report = send_wake_on_lan("a0-b1-c2-d3-e4-f5", Some("127.0.0.1"), Some(rx_port))
            .expect("send_wake_on_lan over loopback");
        assert_eq!(report.mac, "A0:B1:C2:D3:E4:F5");
        assert!(report.packets_sent >= 1);
        assert!(report
            .targets
            .contains(&SocketAddr::from(([127, 0, 0, 1], rx_port))));

        let mut buf = [0u8; 256];
        let (n, _) = rx.recv_from(&mut buf).expect("receive magic packet");
        assert_eq!(n, MAGIC_PACKET_BYTES);
        assert_eq!(
            &buf[..MAGIC_PACKET_BYTES],
            &build_magic_packet([0xA0, 0xB1, 0xC2, 0xD3, 0xE4, 0xF5])
        );
    }

    #[cfg(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd",
        target_os = "dragonfly"
    ))]
    #[test]
    fn bsd_sockaddr_dl_parser_handles_long_ifnames_bounds_and_live_interfaces() {
        fn make_sdl(ifname: &[u8], mac: &[u8], override_len: Option<u8>) -> Vec<u8> {
            let total = 8 + ifname.len() + mac.len();
            let mut raw = vec![0u8; total.max(2)];
            raw[0] = override_len.unwrap_or(total as u8);
            raw[1] = libc::AF_LINK as u8;
            raw[5] = ifname.len() as u8;
            raw[6] = mac.len() as u8;
            raw[8..8 + ifname.len()].copy_from_slice(ifname);
            raw[8 + ifname.len()..8 + ifname.len() + mac.len()].copy_from_slice(mac);
            raw
        }

        let mac = [0x12, 0x34, 0x56, 0x78, 0x9A, 0xBC];
        let short_buf = make_sdl(b"en0", &mac, None);
        let parsed_short =
            unsafe { mac_unix::read_sockaddr_dl_mac(short_buf.as_ptr().cast()) };
        assert_eq!(parsed_short, Some(mac));

        // Interface name longer than 6 bytes exceeds fixed `[c_char; 12]` field in `libc::sockaddr_dl`.
        let long_buf = make_sdl(b"en12345678", &mac, None);
        let parsed_long =
            unsafe { mac_unix::read_sockaddr_dl_mac(long_buf.as_ptr().cast()) };
        assert_eq!(parsed_long, Some(mac));

        // Truncated `sdl_len` must return None without out-of-bounds read.
        let trunc_buf = make_sdl(b"en0", &mac, Some(12));
        let parsed_trunc =
            unsafe { mac_unix::read_sockaddr_dl_mac(trunc_buf.as_ptr().cast()) };
        assert_eq!(parsed_trunc, None);

        // Zero MAC must be rejected.
        let zero_buf = make_sdl(b"en0", &[0; 6], None);
        let parsed_zero =
            unsafe { mac_unix::read_sockaddr_dl_mac(zero_buf.as_ptr().cast()) };
        assert_eq!(parsed_zero, None);

        if let Some(detected) = detect_primary_mac_addr() {
            assert_eq!(normalize_mac_addr(&detected).as_deref(), Some(detected.as_str()));
        }
    }

    #[tokio::test]
    async fn udp_discovery_propagates_normalized_beacon_mac_into_lan_peer() {
        let fp_host = "1234567890abcdef".to_string();
        let fp_ctl = "fedcba0987654321".to_string();

        let host = LanDiscoveryService::start(LanDiscoveryOptions {
            bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
            multicast_v4: None,
            broadcast_targets: Vec::new(),
            beacon_interval_ms: 60_000,
            peer_ttl_ms: 5_000,
            local_fingerprint: Some(fp_host.clone()),
            beacon: Some(
                BeaconIdentity::new(
                    fp_host.clone(),
                    "Mac-Host",
                    Platform::Macos,
                    21120,
                    vec!["127.0.0.1:21120".to_string()],
                )
                .with_mac(Some("aa-bb-cc-dd-ee-01".to_string())),
            ),
        })
        .expect("start host discovery");

        let ctl = LanDiscoveryService::start(LanDiscoveryOptions {
            bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
            multicast_v4: None,
            broadcast_targets: vec![host.local_addr()],
            beacon_interval_ms: 60_000,
            peer_ttl_ms: 5_000,
            local_fingerprint: Some(fp_ctl),
            beacon: None,
        })
        .expect("start controller discovery");

        let mut rx = ctl.subscribe();
        ctl.probe_now();

        let peers = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let current = ctl.peers();
                if !current.is_empty() {
                    return current;
                }
                if let Ok(list) = rx.recv().await {
                    if !list.is_empty() {
                        return list;
                    }
                }
            }
        })
        .await
        .expect("controller receives host beacon with MAC");

        assert_eq!(peers.len(), 1);
        assert_eq!(peers[0].fingerprint, fp_host);
        assert_eq!(peers[0].mac.as_deref(), Some("AA:BB:CC:DD:EE:01"));

        host.shutdown();
        ctl.shutdown();
    }
}
