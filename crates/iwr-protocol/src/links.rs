use std::net::{Ipv4Addr, Ipv6Addr};

use serde::{Deserialize, Serialize};
use url::{form_urlencoded, Url};

use crate::crypto::ProtocolError;
use crate::wire::{SessionMode, VirtualDisplayPreset};
use crate::ws_url::{
    extract_ws_endpoint_fingerprint, has_ws_scheme, is_valid_ws_hostname, normalize_fp16,
    normalize_ws_endpoint, parse_ws_port,
};
use crate::DEFAULT_DIRECT_PORT;

const MAX_RAW_LINK_LENGTH: usize = 2048;
const MAX_PASSWORD_LENGTH: usize = 128;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ConnectLinkData {
    pub addr: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub alt_addrs: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<SessionMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub virtual_display: Option<VirtualDisplayPreset>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub privacy: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkScheme {
    Iwr,
    WebOrigin(String),
}

fn has_dangerous_scheme(s: &str) -> bool {
    let lower_prefix: String = s.chars().take(16).collect::<String>().to_ascii_lowercase();
    for bad in [
        "javascript:",
        "data:",
        "file:",
        "vbscript:",
        "blob:",
        "about:",
    ] {
        if lower_prefix.starts_with(bad) {
            return true;
        }
    }
    false
}

fn parse_port(s: &str) -> Option<u16> {
    parse_ws_port(s)
}

fn is_valid_hostname(host: &str, has_explicit_port: bool) -> bool {
    is_valid_ws_hostname(host, has_explicit_port)
}

pub fn normalize_host_addr(raw: &str, default_port: u16) -> Option<String> {
    if default_port == 0 {
        return None;
    }
    let s = raw.trim();
    if has_ws_scheme(s) {
        return normalize_ws_endpoint(s);
    }
    if s.is_empty()
        || s.len() > 320
        || s.chars().any(char::is_whitespace)
        || s.contains(['%', '/', '?', '#', '@', '\\'])
        || s.contains("://")
        || has_dangerous_scheme(s)
    {
        return None;
    }

    if let Some(rest) = s.strip_prefix('[') {
        let close = rest.find(']')?;
        let ip_part = &rest[..close];
        let ipv6: Ipv6Addr = ip_part.parse().ok()?;
        let after = &rest[close + 1..];
        let port = if after.is_empty() {
            default_port
        } else {
            parse_port(after.strip_prefix(':')?)?
        };
        return Some(format!("[{ipv6}]:{port}"));
    }

    if s.bytes().filter(|&b| b == b':').count() >= 2 {
        let ipv6: Ipv6Addr = s.parse().ok()?;
        return Some(format!("[{ipv6}]:{default_port}"));
    }

    let (host_part, port, has_explicit_port) = match s.split_once(':') {
        Some((h, p)) => (h, parse_port(p)?, true),
        None => (s, default_port, false),
    };

    if host_part.is_empty() {
        return None;
    }

    if host_part.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        if host_part.bytes().filter(|&b| b == b'.').count() != 3 {
            return None;
        }
        let ipv4: Ipv4Addr = host_part.parse().ok()?;
        return Some(format!("{ipv4}:{port}"));
    }

    if !is_valid_hostname(host_part, has_explicit_port) {
        return None;
    }

    Some(format!("{}:{port}", host_part.to_ascii_lowercase()))
}

fn normalize_fingerprint(raw: &str) -> Option<String> {
    normalize_fp16(raw)
}

fn parse_bool_param(raw: &str) -> Option<bool> {
    match raw {
        "1" | "true" => Some(true),
        "0" | "false" => Some(false),
        _ => None,
    }
}

fn mode_to_str(mode: SessionMode) -> &'static str {
    match mode {
        SessionMode::Control => "control",
        SessionMode::View => "view",
        SessionMode::File => "file",
        SessionMode::Terminal => "terminal",
    }
}

fn str_to_mode(s: &str) -> Option<SessionMode> {
    match s {
        "control" => Some(SessionMode::Control),
        "view" => Some(SessionMode::View),
        "file" => Some(SessionMode::File),
        "terminal" => Some(SessionMode::Terminal),
        _ => None,
    }
}

fn preset_to_str(preset: VirtualDisplayPreset) -> &'static str {
    match preset {
        VirtualDisplayPreset::Auto => "auto",
        VirtualDisplayPreset::Phone => "phone",
        VirtualDisplayPreset::Tablet => "tablet",
        VirtualDisplayPreset::Desktop => "desktop",
        VirtualDisplayPreset::Custom => "custom",
    }
}

fn str_to_preset(s: &str) -> Option<VirtualDisplayPreset> {
    match s {
        "auto" => Some(VirtualDisplayPreset::Auto),
        "phone" => Some(VirtualDisplayPreset::Phone),
        "tablet" => Some(VirtualDisplayPreset::Tablet),
        "desktop" => Some(VirtualDisplayPreset::Desktop),
        "custom" => Some(VirtualDisplayPreset::Custom),
        _ => None,
    }
}

pub fn try_build_connect_link(
    data: &ConnectLinkData,
    scheme: LinkScheme,
) -> Result<String, ProtocolError> {
    let primary = normalize_host_addr(&data.addr, DEFAULT_DIRECT_PORT)
        .ok_or(ProtocolError::InvalidConnectLink("invalid addr"))?;

    let mut ser = form_urlencoded::Serializer::new(String::new());
    ser.append_pair("addr", &primary);

    let mut seen_addrs = vec![primary];
    for alt in &data.alt_addrs {
        let norm_alt = normalize_host_addr(alt, DEFAULT_DIRECT_PORT)
            .ok_or(ProtocolError::InvalidConnectLink("invalid alt addr"))?;
        if !seen_addrs.contains(&norm_alt) {
            ser.append_pair("alt", &norm_alt);
            seen_addrs.push(norm_alt);
        }
    }

    if let Some(ref relay_raw) = data.relay {
        if !has_ws_scheme(relay_raw) {
            return Err(ProtocolError::InvalidConnectLink("invalid relay addr"));
        }
        let norm_relay = normalize_ws_endpoint(relay_raw)
            .ok_or(ProtocolError::InvalidConnectLink("invalid relay addr"))?;
        ser.append_pair("relay", &norm_relay);
    }

    if let Some(ref fp) = data.fingerprint {
        let norm_fp = normalize_fingerprint(fp)
            .ok_or(ProtocolError::InvalidConnectLink("invalid 16-hex fingerprint"))?;
        ser.append_pair("fp", &norm_fp);
    }

    if let Some(ref pwd) = data.password {
        if !pwd.is_empty() {
            if pwd.chars().count() > MAX_PASSWORD_LENGTH || pwd.len() > MAX_PASSWORD_LENGTH * 4 {
                return Err(ProtocolError::InvalidConnectLink(
                    "password exceeds maximum length",
                ));
            }
            ser.append_pair("pwd", pwd);
        }
    }

    if let Some(mode) = data.mode {
        ser.append_pair("mode", mode_to_str(mode));
    }

    if let Some(vd) = data.virtual_display {
        ser.append_pair("vd", preset_to_str(vd));
    }

    if let Some(privacy) = data.privacy {
        ser.append_pair("privacy", if privacy { "1" } else { "0" });
    }

    let qs = ser.finish();
    match scheme {
        LinkScheme::Iwr => Ok(format!("iwr://connect?{qs}")),
        LinkScheme::WebOrigin(origin) => {
            let trimmed = origin.trim().trim_end_matches('/');
            let parsed = Url::parse(trimmed)
                .map_err(|_| ProtocolError::InvalidConnectLink("invalid webOrigin URL"))?;
            if parsed.scheme() != "http" && parsed.scheme() != "https" {
                return Err(ProtocolError::InvalidConnectLink(
                    "webOrigin must use http or https",
                ));
            }
            Ok(format!("{trimmed}/#/connect?{qs}"))
        }
    }
}

pub fn build_connect_link(data: &ConnectLinkData, scheme: LinkScheme) -> String {
    try_build_connect_link(data, scheme).expect("invalid ConnectLinkData passed to build_connect_link")
}

fn parse_connect_query(query: &str) -> Option<ConnectLinkData> {
    let mut addr: Option<String> = None;
    let mut raw_alts: Vec<String> = Vec::new();
    let mut relay: Option<String> = None;
    let mut fingerprint: Option<String> = None;
    let mut password: Option<String> = None;
    let mut mode: Option<SessionMode> = None;
    let mut virtual_display: Option<VirtualDisplayPreset> = None;
    let mut privacy: Option<bool> = None;

    for (k, v) in form_urlencoded::parse(query.as_bytes()) {
        match k.as_ref() {
            "addr" | "host" => {
                addr = Some(normalize_host_addr(&v, DEFAULT_DIRECT_PORT)?);
            }
            "alt" => {
                for item in v.split(',') {
                    let trimmed = item.trim();
                    if !trimmed.is_empty() {
                        raw_alts.push(normalize_host_addr(trimmed, DEFAULT_DIRECT_PORT)?);
                    }
                }
            }
            "relay" => {
                let trimmed = v.trim();
                if !trimmed.is_empty() {
                    if !has_ws_scheme(trimmed) {
                        return None;
                    }
                    relay = Some(normalize_ws_endpoint(trimmed)?);
                }
            }
            "fp" | "fingerprint" => {
                fingerprint = Some(normalize_fingerprint(&v)?);
            }
            "pwd" | "password" => {
                if !v.is_empty() {
                    if v.chars().count() > MAX_PASSWORD_LENGTH || v.len() > MAX_PASSWORD_LENGTH * 4 {
                        return None;
                    }
                    password = Some(v.into_owned());
                }
            }
            "mode" => {
                mode = Some(str_to_mode(&v)?);
            }
            "vd" | "vdisplay" | "virtualDisplay" => {
                virtual_display = Some(str_to_preset(&v)?);
            }
            "privacy" => {
                privacy = Some(parse_bool_param(&v)?);
            }
            _ => {}
        }
    }

    let primary = addr?;
    let mut alt_addrs = Vec::new();
    for alt in raw_alts {
        if alt != primary && !alt_addrs.contains(&alt) {
            alt_addrs.push(alt);
        }
    }

    Some(ConnectLinkData {
        addr: primary,
        alt_addrs,
        relay,
        fingerprint,
        password,
        mode,
        virtual_display,
        privacy,
    })
}

fn parse_hash_connect_route(hash: &str) -> Option<ConnectLinkData> {
    let body = hash.strip_prefix('#')?;
    let body = body.strip_prefix('/').unwrap_or(body);
    let (route, query) = body.split_once('?')?;
    if !route.eq_ignore_ascii_case("connect") || query.is_empty() {
        return None;
    }
    parse_connect_query(query)
}

fn parse_uri_connect_link(uri: &str) -> Option<ConnectLinkData> {
    let parsed = Url::parse(uri).ok()?;
    match parsed.scheme() {
        "iwr" => {
            let host = parsed.host_str().unwrap_or("");
            let path = parsed.path().trim_matches('/');
            let target = if !host.is_empty() { host } else { path };
            if !target.is_empty() && !target.eq_ignore_ascii_case("connect") {
                return None;
            }
            let query = parsed.query()?;
            parse_connect_query(query)
        }
        "http" | "https" => {
            if let Some(fragment) = parsed.fragment() {
                return parse_hash_connect_route(&format!("#{fragment}"));
            }
            let clean_path = parsed.path().trim_end_matches('/');
            if clean_path.ends_with("/connect") {
                if let Some(query) = parsed.query() {
                    return parse_connect_query(query);
                }
            }
            None
        }
        "ws" | "wss" => {
            let norm = normalize_ws_endpoint(uri)?;
            let fingerprint = extract_ws_endpoint_fingerprint(&norm);
            Some(ConnectLinkData {
                addr: norm,
                fingerprint,
                ..Default::default()
            })
        }
        _ => None,
    }
}

fn is_standalone_uri(s: &str) -> bool {
    let Some((scheme, _)) = s.split_once("://") else {
        return false;
    };
    let mut bytes = scheme.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    first.is_ascii_alphabetic()
        && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
}

fn extract_uri_token<'a>(haystack: &'a str, needle_lower: &str) -> Option<&'a str> {
    let lower = haystack.to_ascii_lowercase();
    let start = lower.find(needle_lower)?;
    let rest = &haystack[start..];
    let end = rest
        .find(|c: char| {
            c.is_whitespace()
                || matches!(
                    c,
                    '"' | '\'' | '<' | '>' | '。' | '，' | '；' | '）' | '】' | '」'
                )
        })
        .unwrap_or(rest.len());
    Some(&rest[..end])
}

fn has_unsupported_uri_scheme(s: &str) -> bool {
    let bytes = s.as_bytes();
    let mut search_from = 0;
    while let Some(rel) = s[search_from..].find("://") {
        let idx = search_from + rel;
        let mut start = idx;
        while start > 0
            && (bytes[start - 1].is_ascii_alphanumeric()
                || matches!(bytes[start - 1], b'+' | b'-' | b'.'))
        {
            start -= 1;
        }
        let scheme = &s[start..idx];
        if !scheme.eq_ignore_ascii_case("ws") && !scheme.eq_ignore_ascii_case("wss") {
            return true;
        }
        search_from = idx + 3;
    }
    false
}

#[derive(Clone, Copy)]
enum InviteField {
    Addr,
    Alt,
    Relay,
    Fingerprint,
    Password,
}

fn classify_invite_label(label: &str) -> Option<InviteField> {
    let clean = label.trim().trim_start_matches(['-', '*', '•', ' ']).trim();
    let lower = clean.to_ascii_lowercase();
    match lower.as_str() {
        "addr" | "address" | "host" | "endpoint" | "ip" | "地址" | "直连地址" | "目标地址"
        | "主机" => Some(InviteField::Addr),
        "alt" | "备用地址" => Some(InviteField::Alt),
        "relay" | "中继" | "中继地址" => Some(InviteField::Relay),
        "fp" | "fingerprint" | "指纹" | "设备指纹" => Some(InviteField::Fingerprint),
        "pwd" | "pass" | "password" | "密码" | "口令" | "临时密码" => {
            Some(InviteField::Password)
        }
        _ => None,
    }
}

fn split_labeled_line(line: &str) -> Option<(InviteField, &str)> {
    for (idx, ch) in line.char_indices() {
        if ch == ':' || ch == '：' {
            let prefix = &line[..idx];
            if let Some(field) = classify_invite_label(prefix) {
                let value = line[idx + ch.len_utf8()..].trim();
                return Some((field, value));
            }
        }
    }
    None
}

pub fn parse_connect_link(raw: &str) -> Option<ConnectLinkData> {
    if raw.is_empty() || raw.len() > MAX_RAW_LINK_LENGTH {
        return None;
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() || has_dangerous_scheme(trimmed) {
        return None;
    }

    if trimmed.starts_with('#') {
        return parse_hash_connect_route(trimmed);
    }

    if !trimmed.chars().any(char::is_whitespace) {
        if is_standalone_uri(trimmed) {
            return parse_uri_connect_link(trimmed);
        }
        if !trimmed.contains("://") {
            return normalize_host_addr(trimmed, DEFAULT_DIRECT_PORT).map(|addr| ConnectLinkData {
                addr,
                ..Default::default()
            });
        }
    }

    if let Some(tok) = extract_uri_token(trimmed, "iwr://") {
        return parse_uri_connect_link(tok);
    }
    for scheme in ["https://", "http://"] {
        if let Some(tok) = extract_uri_token(trimmed, scheme) {
            return parse_uri_connect_link(tok);
        }
    }

    if has_unsupported_uri_scheme(trimmed) {
        return None;
    }

    let mut addr: Option<String> = None;
    let mut alt_addrs: Vec<String> = Vec::new();
    let mut relay: Option<String> = None;
    let mut fingerprint: Option<String> = None;
    let mut password: Option<String> = None;

    for line in trimmed.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some((field, val)) = split_labeled_line(line) {
            let first_token = val.split_whitespace().next()?;
            match field {
                InviteField::Addr => {
                    addr = Some(normalize_host_addr(first_token, DEFAULT_DIRECT_PORT)?);
                }
                InviteField::Alt => {
                    for part in first_token.split(',') {
                        let p = part.trim();
                        if !p.is_empty() {
                            alt_addrs.push(normalize_host_addr(p, DEFAULT_DIRECT_PORT)?);
                        }
                    }
                }
                InviteField::Relay => {
                    if !has_ws_scheme(first_token) {
                        return None;
                    }
                    relay = Some(normalize_ws_endpoint(first_token)?);
                }
                InviteField::Fingerprint => {
                    fingerprint = Some(normalize_fingerprint(first_token)?);
                }
                InviteField::Password => {
                    if first_token.chars().count() > MAX_PASSWORD_LENGTH {
                        return None;
                    }
                    password = Some(first_token.to_string());
                }
            }
        }
    }

    if addr.is_none() {
        for tok in trimmed.split_whitespace() {
            let cleaned = tok.trim_matches(|c: char| matches!(c, ',' | ';' | '，' | '；' | '。'));
            if let Some(norm) = normalize_host_addr(cleaned, DEFAULT_DIRECT_PORT) {
                addr = Some(norm);
                break;
            }
        }
    }
    if addr.is_none() {
        if let Some(ws_tok) =
            extract_uri_token(trimmed, "wss://").or_else(|| extract_uri_token(trimmed, "ws://"))
        {
            return parse_uri_connect_link(ws_tok);
        }
    }
    if let Some(ref primary_addr) = addr {
        if fingerprint.is_none() && has_ws_scheme(primary_addr) {
            fingerprint = extract_ws_endpoint_fingerprint(primary_addr);
        }
    }

    let primary = addr?;
    alt_addrs.retain(|a| a != &primary);

    Some(ConnectLinkData {
        addr: primary,
        alt_addrs,
        relay,
        fingerprint,
        password,
        ..Default::default()
    })
}
