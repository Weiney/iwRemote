#[cfg(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly"
))]
pub(crate) unsafe fn read_sockaddr_dl_mac(sa_ptr: *const libc::sockaddr) -> Option<[u8; 6]> {
    const _: () = assert!(std::mem::offset_of!(libc::sockaddr_dl, sdl_len) == 0);
    const _: () = assert!(std::mem::offset_of!(libc::sockaddr_dl, sdl_family) == 1);
    const _: () = assert!(std::mem::offset_of!(libc::sockaddr_dl, sdl_nlen) == 5);
    const _: () = assert!(std::mem::offset_of!(libc::sockaddr_dl, sdl_alen) == 6);
    const _: () = assert!(std::mem::offset_of!(libc::sockaddr_dl, sdl_data) == 8);

    if sa_ptr.is_null() {
        return None;
    }
    let base = sa_ptr.cast::<u8>();
    // SAFETY: [Category 8/10 — FFI & Bounds] Caller guarantees `sa_ptr` points to a valid
    // `sockaddr` allocation with at least 2 readable header bytes (`sdl_len`, `sdl_family`).
    let (total_len, family) = unsafe { (usize::from(*base), i32::from(*base.add(1))) };
    if family != libc::AF_LINK || total_len < 8 {
        return None;
    }
    // SAFETY: [Category 10 — Out-of-bounds] `total_len >= 8` proves offsets 5 (`sdl_nlen`)
    // and 6 (`sdl_alen`) lie within the initialized `sdl_len`-byte `sockaddr_dl` buffer.
    let (nlen, alen) = unsafe { (usize::from(*base.add(5)), usize::from(*base.add(6))) };
    if alen != 6 {
        return None;
    }
    let mac_offset = 8usize.checked_add(nlen)?;
    let mac_end = mac_offset.checked_add(6)?;
    if mac_end > total_len {
        return None;
    }
    let mut mac = [0u8; 6];
    // SAFETY: [Category 10 — Out-of-bounds] `mac_offset + 6 <= total_len` was checked above,
    // and `mac` is a distinct stack buffer so regions do not overlap.
    unsafe {
        std::ptr::copy_nonoverlapping(base.add(mac_offset), mac.as_mut_ptr(), 6);
    }
    if mac == [0; 6] || mac == [0xFF; 6] {
        return None;
    }
    Some(mac)
}

#[cfg(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly"
))]
pub(crate) fn detect_unix_primary_mac() -> Option<String> {
    use std::collections::BTreeMap;
    use std::net::IpAddr;

    let mut head: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: [Category 8 — FFI] `head` is a valid out-pointer for `libc::getifaddrs`.
    let rc = unsafe { libc::getifaddrs(&mut head) };
    if rc != 0 || head.is_null() {
        return None;
    }
    let _guard = crate::IfAddrsGuard(head);

    let mut mac_by_iface: BTreeMap<String, [u8; 6]> = BTreeMap::new();
    let mut ipv4_prio_by_iface: BTreeMap<String, u8> = BTreeMap::new();

    let mut cur = head;
    while !cur.is_null() {
        // SAFETY: [Category 3 — Lifetime] `cur` is a non-null node owned by `_guard`.
        let ifa = unsafe { &*cur };
        cur = ifa.ifa_next;

        let flags = ifa.ifa_flags;
        let is_up = (flags & (libc::IFF_UP as libc::c_uint)) != 0;
        let is_loopback = (flags & (libc::IFF_LOOPBACK as libc::c_uint)) != 0;
        if !is_up || is_loopback || ifa.ifa_addr.is_null() || ifa.ifa_name.is_null() {
            continue;
        }
        // SAFETY: [Category 8 — FFI] `ifa.ifa_name` is non-null and NUL-terminated within `_guard`.
        let name = unsafe { std::ffi::CStr::from_ptr(ifa.ifa_name) }
            .to_string_lossy()
            .into_owned();
        if crate::wol::is_wol_excluded_iface(&name) {
            continue;
        }
        // SAFETY: [Category 8 — FFI] `ifa.ifa_addr` is non-null and owned by `_guard`.
        if let Some(mac) = unsafe { read_sockaddr_dl_mac(ifa.ifa_addr) } {
            mac_by_iface.entry(name).or_insert(mac);
            continue;
        }
        // SAFETY: [Category 8 — FFI] `ifa.ifa_addr` is non-null and owned by `_guard`.
        if let Some(v4) = unsafe { crate::read_sockaddr_ipv4(ifa.ifa_addr, false) } {
            if crate::is_routable_ip(IpAddr::V4(v4), false) {
                let prio = crate::ip_priority(IpAddr::V4(v4));
                let slot = ipv4_prio_by_iface.entry(name).or_insert(u8::MAX);
                if prio < *slot {
                    *slot = prio;
                }
            }
        }
    }

    mac_by_iface
        .into_iter()
        .min_by(|(name_a, _), (name_b, _)| {
            let prio_a = ipv4_prio_by_iface.get(name_a).copied().unwrap_or(u8::MAX);
            let prio_b = ipv4_prio_by_iface.get(name_b).copied().unwrap_or(u8::MAX);
            let has_v4_a = u8::from(prio_a == u8::MAX);
            let has_v4_b = u8::from(prio_b == u8::MAX);
            let pref_a = u8::from(!name_a.starts_with("en") && !name_a.starts_with("em"));
            let pref_b = u8::from(!name_b.starts_with("en") && !name_b.starts_with("em"));
            (has_v4_a, pref_a, prio_a, name_a).cmp(&(has_v4_b, pref_b, prio_b, name_b))
        })
        .and_then(|(_, mac)| crate::wol::format_mac_bytes(mac))
}

#[cfg(target_os = "linux")]
#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct LinuxMacCandidateRank {
    operstate_tier: u8,
    ipv4_tier: u8,
    hardware_tier: u8,
    prefix_tier: u8,
    ipv4_prio: u8,
    iface: String,
}

#[cfg(target_os = "linux")]
struct LinuxMacCandidate {
    rank: LinuxMacCandidateRank,
    mac: String,
}

#[cfg(target_os = "linux")]
pub(crate) fn detect_unix_primary_mac() -> Option<String> {
    use std::collections::BTreeMap;
    use std::fs;
    use std::net::IpAddr;
    use std::path::Path;

    let mut ipv4_prio_by_iface: BTreeMap<String, u8> = BTreeMap::new();
    let mut head: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: [Category 8 — FFI] `head` is a valid out-pointer for `libc::getifaddrs`.
    let rc = unsafe { libc::getifaddrs(&mut head) };
    if rc == 0 && !head.is_null() {
        let _guard = crate::IfAddrsGuard(head);
        let mut cur = head;
        while !cur.is_null() {
            // SAFETY: [Category 3 — Lifetime] `cur` is a non-null node owned by `_guard`.
            let ifa = unsafe { &*cur };
            cur = ifa.ifa_next;
            let flags = ifa.ifa_flags;
            let is_up = (flags & (libc::IFF_UP as libc::c_uint)) != 0;
            let is_loopback = (flags & (libc::IFF_LOOPBACK as libc::c_uint)) != 0;
            if !is_up || is_loopback || ifa.ifa_addr.is_null() || ifa.ifa_name.is_null() {
                continue;
            }
            // SAFETY: [Category 8 — FFI] `ifa.ifa_name` is non-null and NUL-terminated within `_guard`.
            let name = unsafe { std::ffi::CStr::from_ptr(ifa.ifa_name) }
                .to_string_lossy()
                .into_owned();
            if crate::wol::is_wol_excluded_iface(&name) {
                continue;
            }
            // SAFETY: [Category 8 — FFI] `ifa.ifa_addr` is non-null and owned by `_guard`.
            if let Some(v4) = unsafe { crate::read_sockaddr_ipv4(ifa.ifa_addr, false) } {
                if crate::is_routable_ip(IpAddr::V4(v4), false) {
                    let prio = crate::ip_priority(IpAddr::V4(v4));
                    let slot = ipv4_prio_by_iface.entry(name).or_insert(u8::MAX);
                    if prio < *slot {
                        *slot = prio;
                    }
                }
            }
        }
    }

    let entries = fs::read_dir(Path::new("/sys/class/net")).ok()?;
    let mut best: Option<LinuxMacCandidate> = None;

    for entry in entries.flatten() {
        let iface = entry.file_name().to_string_lossy().into_owned();
        if crate::wol::is_wol_excluded_iface(&iface) {
            continue;
        }
        let iface_dir = entry.path();
        if iface_dir.join("bridge").exists() {
            continue;
        }
        let Ok(raw_mac) = fs::read_to_string(iface_dir.join("address")) else {
            continue;
        };
        let Some(mac) = crate::wol::normalize_mac_addr(&raw_mac) else {
            continue;
        };
        let operstate = fs::read_to_string(iface_dir.join("operstate"))
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        let ipv4_prio = ipv4_prio_by_iface.get(&iface).copied().unwrap_or(u8::MAX);
        if operstate == "down" && ipv4_prio == u8::MAX {
            continue;
        }
        let is_lan =
            iface.starts_with("en") || iface.starts_with("eth") || iface.starts_with("wl");
        let rank = LinuxMacCandidateRank {
            operstate_tier: u8::from(operstate != "up" && ipv4_prio == u8::MAX),
            ipv4_tier: u8::from(ipv4_prio == u8::MAX),
            hardware_tier: u8::from(!iface_dir.join("device").exists()),
            prefix_tier: u8::from(!is_lan),
            ipv4_prio,
            iface,
        };
        if best.as_ref().is_none_or(|cur| rank < cur.rank) {
            best = Some(LinuxMacCandidate { rank, mac });
        }
    }
    best.map(|cand| cand.mac)
}

#[cfg(not(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly",
    target_os = "linux"
)))]
pub(crate) fn detect_unix_primary_mac() -> Option<String> {
    None
}
