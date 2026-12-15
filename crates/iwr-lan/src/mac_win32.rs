use std::net::{IpAddr, Ipv4Addr};

use windows_sys::Win32::Foundation::{ERROR_BUFFER_OVERFLOW, NO_ERROR};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    GetAdaptersAddresses, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST,
    IF_TYPE_ETHERNET_CSMACD, IF_TYPE_IEEE80211, IF_TYPE_SOFTWARE_LOOPBACK, IP_ADAPTER_ADDRESSES_LH,
};
use windows_sys::Win32::NetworkManagement::Ndis::IfOperStatusUp;
use windows_sys::Win32::Networking::WinSock::{AF_INET, SOCKADDR_IN};

unsafe fn read_pwstr_bounded(ptr: *const u16, max_units: usize) -> String {
    if ptr.is_null() {
        return String::new();
    }
    let mut len = 0usize;
    while len < max_units {
        // SAFETY: [Category 8/10 — FFI & Bounds] `ptr` is a Win32 NUL-terminated UTF-16 string
        // inside the `GetAdaptersAddresses` buffer; scan stops at NUL or `max_units`.
        let unit = unsafe { *ptr.add(len) };
        if unit == 0 {
            break;
        }
        len += 1;
    }
    // SAFETY: [Category 10 — Out-of-bounds] `0..len` was verified readable from `ptr` above.
    let slice = unsafe { std::slice::from_raw_parts(ptr, len) };
    String::from_utf16_lossy(slice)
}

fn is_windows_virtual_adapter(text: &str) -> bool {
    const VIRTUAL_TOKENS: &[&str] = &[
        "vethernet",
        "hyper-v",
        "wsl",
        "vmware",
        "virtualbox",
        "docker",
        "tailscale",
        "wireguard",
        "wintun",
        "zerotier",
        "loopback",
        "bluetooth",
    ];
    let lower = text.to_ascii_lowercase();
    VIRTUAL_TOKENS.iter().any(|tok| lower.contains(tok))
}

pub(crate) fn detect_windows_primary_mac() -> Option<String> {
    let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
    let mut byte_len: u32 = 16 * 1024;
    let mut aligned_buf: Vec<u64> = Vec::new();
    let mut succeeded = false;

    for _ in 0..3 {
        let word_len = (byte_len as usize).div_ceil(8).max(1);
        aligned_buf.resize(word_len, 0);
        // SAFETY: [Category 6/8 — Alignment & FFI] `aligned_buf` is `u64`-aligned (matching
        // `IP_ADAPTER_ADDRESSES_LH.Alignment: u64`) and holds at least `byte_len` writable bytes.
        let rc = unsafe {
            GetAdaptersAddresses(
                u32::from(AF_INET),
                flags,
                std::ptr::null(),
                aligned_buf.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>(),
                &mut byte_len,
            )
        };
        if rc == NO_ERROR {
            succeeded = true;
            break;
        }
        if rc != ERROR_BUFFER_OVERFLOW || byte_len > 1024 * 1024 {
            return None;
        }
    }
    if !succeeded || aligned_buf.is_empty() {
        return None;
    }

    let mut best: Option<((u8, u8, u8, u32), String)> = None;
    let mut cur: *const IP_ADAPTER_ADDRESSES_LH =
        aligned_buf.as_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();

    while !cur.is_null() {
        // SAFETY: [Category 3/6 — Lifetime & Alignment] `cur` points to an initialized node
        // inside `aligned_buf` populated by `GetAdaptersAddresses`.
        let adapter = unsafe { &*cur };
        cur = adapter.Next;

        if adapter.OperStatus != IfOperStatusUp
            || adapter.IfType == IF_TYPE_SOFTWARE_LOOPBACK
            || adapter.PhysicalAddressLength != 6
        {
            continue;
        }
        let mac_raw = [
            adapter.PhysicalAddress[0],
            adapter.PhysicalAddress[1],
            adapter.PhysicalAddress[2],
            adapter.PhysicalAddress[3],
            adapter.PhysicalAddress[4],
            adapter.PhysicalAddress[5],
        ];
        let Some(mac) = crate::wol::format_mac_bytes(mac_raw) else {
            continue;
        };
        // SAFETY: [Category 8 — FFI] `FriendlyName` is a valid PWSTR pointer within `aligned_buf`.
        let friendly = unsafe { read_pwstr_bounded(adapter.FriendlyName, 256) };
        // SAFETY: [Category 8 — FFI] `Description` is a valid PWSTR pointer within `aligned_buf`.
        let desc = unsafe { read_pwstr_bounded(adapter.Description, 256) };
        if is_windows_virtual_adapter(&friendly) || is_windows_virtual_adapter(&desc) {
            continue;
        }

        let mut best_v4_prio = u8::MAX;
        let mut uni = adapter.FirstUnicastAddress;
        while !uni.is_null() {
            // SAFETY: [Category 3 — Lifetime] `uni` is a valid unicast node within `aligned_buf`.
            let u = unsafe { &*uni };
            uni = u.Next;
            let sa_ptr = u.Address.lpSockaddr;
            if !sa_ptr.is_null()
                && usize::try_from(u.Address.iSockaddrLength).unwrap_or(0)
                    >= std::mem::size_of::<SOCKADDR_IN>()
            {
                // SAFETY: [Category 6/10 — Alignment & Bounds] `iSockaddrLength >= size_of::<SOCKADDR_IN>()`
                // and `read_unaligned` handles arbitrary socket address alignment.
                let sin = unsafe { std::ptr::read_unaligned(sa_ptr.cast::<SOCKADDR_IN>()) };
                if sin.sin_family == AF_INET {
                    // SAFETY: [Category 5 — Union] `S_addr` is plain `u32` IPv4 in network byte order.
                    let s_addr = unsafe { sin.sin_addr.S_un.S_addr };
                    let v4 = Ipv4Addr::from(u32::from_be(s_addr));
                    if crate::is_routable_ip(IpAddr::V4(v4), false) {
                        best_v4_prio = best_v4_prio.min(crate::ip_priority(IpAddr::V4(v4)));
                    }
                }
            }
        }

        let no_v4 = u8::from(best_v4_prio == u8::MAX);
        let type_rank = match adapter.IfType {
            IF_TYPE_ETHERNET_CSMACD => 0,
            IF_TYPE_IEEE80211 => 1,
            _ => 2,
        };
        let rank = (no_v4, type_rank, best_v4_prio, adapter.Ipv4Metric);
        match best {
            Some((ref best_rank, _)) if &rank >= best_rank => {}
            _ => best = Some((rank, mac)),
        }
    }
    best.map(|(_, mac)| mac)
}
