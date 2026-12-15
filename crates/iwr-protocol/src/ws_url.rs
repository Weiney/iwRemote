use std::net::{Ipv4Addr, Ipv6Addr};

use url::form_urlencoded;

pub(crate) fn parse_ws_port(s: &str) -> Option<u16> {
    if s.is_empty() || s.len() > 5 || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse::<u16>().ok().filter(|&p| p != 0)
}

pub(crate) fn is_valid_ws_hostname(host: &str, has_explicit_port: bool) -> bool {
    if host.is_empty() || host.len() > 253 {
        return false;
    }
    let labels: Vec<&str> = host.split('.').collect();
    if labels.iter().any(|l| {
        l.is_empty()
            || l.len() > 63
            || l.starts_with('-')
            || l.ends_with('-')
            || !l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    }) {
        return false;
    }
    if labels[labels.len() - 1].bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    !(labels.len() == 1 && !has_explicit_port && !host.eq_ignore_ascii_case("localhost"))
}

pub(crate) fn normalize_fp16(raw: &str) -> Option<String> {
    (raw.len() == 16 && raw.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| raw.to_ascii_lowercase())
}

pub fn has_ws_scheme(raw: &str) -> bool {
    let t = raw.trim();
    t.get(..5).is_some_and(|p| p.eq_ignore_ascii_case("ws://"))
        || t.get(..6).is_some_and(|p| p.eq_ignore_ascii_case("wss://"))
}

fn normalize_ws_authority(authority: &str) -> Option<String> {
    if authority.is_empty()
        || authority.contains(['%', '/', '?', '#', '@', '\\'])
        || authority.chars().any(char::is_whitespace)
    {
        return None;
    }
    if let Some(rest) = authority.strip_prefix('[') {
        let close = rest.find(']')?;
        let ipv6: Ipv6Addr = rest[..close].parse().ok()?;
        let after = &rest[close + 1..];
        if after.is_empty() {
            return Some(format!("[{ipv6}]"));
        }
        let port = parse_ws_port(after.strip_prefix(':')?)?;
        return Some(format!("[{ipv6}]:{port}"));
    }
    if authority.bytes().filter(|&b| b == b':').count() >= 2 {
        return None;
    }
    let (host_part, opt_port) = match authority.split_once(':') {
        Some((h, p)) => (h, Some(parse_ws_port(p)?)),
        None => (authority, None),
    };
    if host_part.is_empty() {
        return None;
    }
    let norm_host = if host_part.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        if host_part.bytes().filter(|&b| b == b'.').count() != 3 {
            return None;
        }
        host_part.parse::<Ipv4Addr>().ok()?.to_string()
    } else if is_valid_ws_hostname(host_part, opt_port.is_some()) {
        host_part.to_ascii_lowercase()
    } else {
        return None;
    };
    Some(match opt_port {
        Some(port) => format!("{norm_host}:{port}"),
        None => norm_host,
    })
}

fn normalize_ws_path(raw_path: &str) -> Option<String> {
    if raw_path.is_empty() || raw_path == "/" {
        return Some(String::new());
    }
    let trimmed = raw_path.strip_prefix('/')?.trim_end_matches('/');
    if trimmed.is_empty() {
        return Some(String::new());
    }
    let mut out = String::with_capacity(trimmed.len() + 1);
    for seg in trimmed.split('/') {
        if seg.is_empty()
            || seg == "."
            || seg == ".."
            || !seg
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~'))
        {
            return None;
        }
        out.push('/');
        out.push_str(seg);
    }
    Some(out)
}

fn normalize_ws_query(raw_query: &str) -> Option<String> {
    if raw_query.is_empty() {
        return Some(String::new());
    }
    if !raw_query.bytes().all(|b| {
        b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~' | b'%' | b'&' | b'=' | b'+')
    }) {
        return None;
    }
    let mut ser = form_urlencoded::Serializer::new(String::new());
    let mut count = 0usize;
    for (k, v) in form_urlencoded::parse(raw_query.as_bytes()) {
        if k.is_empty() {
            return None;
        }
        if k == "fp" || k == "fingerprint" {
            ser.append_pair("fp", &normalize_fp16(&v)?);
        } else {
            ser.append_pair(&k, &v);
        }
        count += 1;
    }
    (count > 0).then(|| ser.finish())
}

pub fn normalize_ws_endpoint(raw: &str) -> Option<String> {
    let s = raw.trim();
    if s.is_empty()
        || s.len() > 320
        || s.chars().any(char::is_whitespace)
        || s.contains(['#', '@', '\\'])
    {
        return None;
    }
    let (scheme, rest) = if s.get(..5).is_some_and(|p| p.eq_ignore_ascii_case("ws://")) {
        ("ws", &s[5..])
    } else if s.get(..6).is_some_and(|p| p.eq_ignore_ascii_case("wss://")) {
        ("wss", &s[6..])
    } else {
        return None;
    };
    let (authority, tail) = match rest.find(['/', '?']) {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, ""),
    };
    if authority.to_ascii_lowercase().contains("%40") {
        return None;
    }
    let norm_auth = normalize_ws_authority(authority)?;
    let (raw_path, raw_query) = match tail.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (tail, None),
    };
    let norm_path = normalize_ws_path(raw_path)?;
    let norm_query = match raw_query {
        Some(q) => normalize_ws_query(q)?,
        None => String::new(),
    };
    if norm_query.is_empty() {
        Some(format!("{scheme}://{norm_auth}{norm_path}"))
    } else {
        let effective_path = if norm_path.is_empty() { "/" } else { &norm_path };
        Some(format!("{scheme}://{norm_auth}{effective_path}?{norm_query}"))
    }
}

pub fn normalize_relay_base_url(raw: &str) -> Option<String> {
    let norm = normalize_ws_endpoint(raw)?;
    let without_query = norm.split('?').next().unwrap_or(&norm).trim_end_matches('/');
    for suffix in ["/iwr-relay/connect", "/iwr-relay/host", "/iwr-relay/pair", "/iwr-direct"] {
        if let Some(stripped) = without_query.strip_suffix(suffix) {
            return (!stripped.is_empty()).then(|| stripped.to_string());
        }
    }
    (!norm.contains('?')).then(|| without_query.to_string())
}

pub fn build_relay_connect_endpoint(relay_base: &str, fingerprint: &str) -> Option<String> {
    let base = normalize_relay_base_url(relay_base)?;
    let fp = normalize_fp16(fingerprint.trim())?;
    Some(format!("{base}/iwr-relay/connect?fp={fp}"))
}

pub fn extract_ws_endpoint_fingerprint(endpoint: &str) -> Option<String> {
    let norm = normalize_ws_endpoint(endpoint)?;
    let (_, query) = norm.split_once('?')?;
    for (k, v) in form_urlencoded::parse(query.as_bytes()) {
        if k == "fp" || k == "fingerprint" {
            return normalize_fp16(&v);
        }
    }
    None
}
