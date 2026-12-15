use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket as StdUdpSocket};

use serde::{Deserialize, Serialize};

pub const MAGIC_PACKET_BYTES: usize = 102;
pub const DEFAULT_WOL_PORT: u16 = 9;
pub const FALLBACK_WOL_PORT: u16 = 7;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WakeOnLanReport {
    pub mac: String,
    pub targets: Vec<SocketAddr>,
    pub packets_sent: usize,
}

fn decode_hex_pair(hi: u8, lo: u8) -> Option<u8> {
    let h = match hi {
        b'0'..=b'9' => hi - b'0',
        b'a'..=b'f' => hi - b'a' + 10,
        b'A'..=b'F' => hi - b'A' + 10,
        _ => return None,
    };
    let l = match lo {
        b'0'..=b'9' => lo - b'0',
        b'a'..=b'f' => lo - b'a' + 10,
        b'A'..=b'F' => lo - b'A' + 10,
        _ => return None,
    };
    Some((h << 4) | l)
}

pub fn parse_mac_bytes(raw: &str) -> Option<[u8; 6]> {
    let b = raw.trim().as_bytes();
    let mut out = [0u8; 6];
    if b.len() == 17 {
        let sep = b[2];
        if (sep != b':' && sep != b'-')
            || b[5] != sep
            || b[8] != sep
            || b[11] != sep
            || b[14] != sep
        {
            return None;
        }
        for (idx, slot) in out.iter_mut().enumerate() {
            let base = idx * 3;
            *slot = decode_hex_pair(b[base], b[base + 1])?;
        }
    } else if b.len() == 12 {
        for (idx, slot) in out.iter_mut().enumerate() {
            let base = idx * 2;
            *slot = decode_hex_pair(b[base], b[base + 1])?;
        }
    } else {
        return None;
    }
    if out == [0; 6] || out == [0xFF; 6] {
        return None;
    }
    Some(out)
}

pub fn format_mac_bytes(mac: [u8; 6]) -> Option<String> {
    if mac == [0; 6] || mac == [0xFF; 6] {
        return None;
    }
    Some(format!(
        "{:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
        mac[0], mac[1], mac[2], mac[3], mac[4], mac[5]
    ))
}

pub fn normalize_mac_addr(raw: &str) -> Option<String> {
    parse_mac_bytes(raw).and_then(format_mac_bytes)
}

pub const fn build_magic_packet(mac: [u8; 6]) -> [u8; MAGIC_PACKET_BYTES] {
    let mut packet = [0xFFu8; MAGIC_PACKET_BYTES];
    let mut copy_idx = 0;
    while copy_idx < 16 {
        let base = 6 + copy_idx * 6;
        let mut i = 0;
        while i < 6 {
            packet[base + i] = mac[i];
            i += 1;
        }
        copy_idx += 1;
    }
    packet
}

pub fn resolve_wol_ipv4_target(raw: &str) -> Option<Ipv4Addr> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.starts_with('[') {
        return None;
    }
    let ip = if let Ok(v4) = trimmed.parse::<Ipv4Addr>() {
        v4
    } else if let Ok(sa) = trimmed.parse::<SocketAddrV4>() {
        *sa.ip()
    } else {
        return None;
    };
    if ip.is_unspecified() || ip.is_multicast() {
        return None;
    }
    if ip.is_loopback() || ip == Ipv4Addr::BROADCAST || ip.octets()[3] == 255 {
        return Some(ip);
    }
    if crate::is_rfc1918_ipv4(ip) {
        let o = ip.octets();
        return Some(Ipv4Addr::new(o[0], o[1], o[2], 255));
    }
    Some(ip)
}

pub fn send_wake_on_lan(
    mac: &str,
    broadcast_addr: Option<&str>,
    port: Option<u16>,
) -> io::Result<WakeOnLanReport> {
    let mac_bytes = parse_mac_bytes(mac)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid MAC address"))?;
    let canonical_mac = format_mac_bytes(mac_bytes)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid MAC address"))?;
    let packet = build_magic_packet(mac_bytes);

    let primary_port = port.filter(|&p| p > 0).unwrap_or(DEFAULT_WOL_PORT);
    let mut target_ports = Vec::with_capacity(2);
    target_ports.push(primary_port);
    if primary_port != FALLBACK_WOL_PORT {
        target_ports.push(FALLBACK_WOL_PORT);
    }

    let mut target_ips = Vec::with_capacity(6);
    if let Some(ip) = broadcast_addr.and_then(resolve_wol_ipv4_target) {
        target_ips.push(ip);
    }
    if !target_ips.contains(&Ipv4Addr::BROADCAST) {
        target_ips.push(Ipv4Addr::BROADCAST);
    }
    for bcast in crate::enumerate_interface_info().subnet_broadcasts {
        if !target_ips.contains(&bcast) {
            target_ips.push(bcast);
        }
    }

    let sock = StdUdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
    sock.set_broadcast(true)?;

    let mut sent_targets = Vec::with_capacity(target_ips.len() * target_ports.len());
    let mut packets_sent = 0usize;
    let mut last_err: Option<io::Error> = None;

    for ip in target_ips {
        for &dst_port in &target_ports {
            let dst = SocketAddr::new(IpAddr::V4(ip), dst_port);
            match sock.send_to(&packet, dst) {
                Ok(_) => {
                    sent_targets.push(dst);
                    packets_sent += 1;
                }
                Err(err) => last_err = Some(err),
            }
        }
    }

    if packets_sent == 0 {
        return Err(last_err.unwrap_or_else(|| {
            io::Error::new(
                io::ErrorKind::AddrNotAvailable,
                "no reachable Wake-on-LAN broadcast target",
            )
        }));
    }

    Ok(WakeOnLanReport {
        mac: canonical_mac,
        targets: sent_targets,
        packets_sent,
    })
}

#[cfg_attr(
    not(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd",
        target_os = "dragonfly",
        target_os = "linux"
    )),
    allow(dead_code)
)]
pub(crate) fn is_wol_excluded_iface(name: &str) -> bool {
    const TUNNEL_PREFIXES: &[&str] = &[
        "utun", "tun", "tap", "wg", "tailscale", "zt", "sit", "gre", "ipsec", "ip6tnl",
    ];
    if crate::is_noisy_interface_name(name) {
        return true;
    }
    let lower = name.trim().to_ascii_lowercase();
    TUNNEL_PREFIXES.iter().any(|p| lower.starts_with(p))
}

pub fn detect_primary_mac_addr() -> Option<String> {
    #[cfg(unix)]
    {
        crate::mac_unix::detect_unix_primary_mac()
    }
    #[cfg(target_os = "windows")]
    {
        crate::mac_win32::detect_windows_primary_mac()
    }
    #[cfg(not(any(unix, target_os = "windows")))]
    {
        None
    }
}
