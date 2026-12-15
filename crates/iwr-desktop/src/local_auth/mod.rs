#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod win32;
#[cfg(windows)]
mod win32_verify;

#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Serialize;

pub const GRACE_TTL: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct LocalAuthResponse {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

impl LocalAuthResponse {
    pub fn ok() -> Self {
        Self {
            ok: true,
            error: None,
            message: None,
        }
    }

    pub fn err(code: &'static str, message: Option<String>) -> Self {
        Self {
            ok: false,
            error: Some(code),
            message,
        }
    }
}

pub struct LocalAuthManager {
    leases: Mutex<BTreeMap<String, Instant>>,
    prompt_lock: Mutex<()>,
}

impl Default for LocalAuthManager {
    fn default() -> Self {
        Self::new()
    }
}

impl LocalAuthManager {
    pub fn new() -> Self {
        Self {
            leases: Mutex::new(BTreeMap::new()),
            prompt_lock: Mutex::new(()),
        }
    }

    fn lease_key(session_scope_id: Option<&str>, target_key: Option<&str>) -> Option<String> {
        let sid = session_scope_id?.trim();
        let tk = target_key?.trim();
        if sid.is_empty() || tk.is_empty() {
            return None;
        }
        Some(format!("{sid}|{tk}"))
    }

    fn wildcard_lease_key(session_scope_id: Option<&str>) -> Option<String> {
        let sid = session_scope_id?.trim();
        if sid.is_empty() {
            return None;
        }
        Some(format!("{sid}|*"))
    }

    pub fn authenticate(
        &self,
        reason: &str,
        session_scope_id: Option<&str>,
        target_key: Option<&str>,
    ) -> LocalAuthResponse {
        self.authenticate_at(session_scope_id, target_key, Instant::now(), || {
            if let Some(fake) = fake_local_auth_override() {
                return fake;
            }
            platform_authenticate(reason)
        })
    }

    fn has_valid_lease(
        &self,
        key: Option<&str>,
        wildcard_key: Option<&str>,
        now: Instant,
    ) -> bool {
        let Some(k) = key else {
            return false;
        };
        let mut guard = self.leases.lock().unwrap_or_else(|e| e.into_inner());
        guard.retain(|_, ts| now.saturating_duration_since(*ts) < GRACE_TTL);
        guard.contains_key(k)
            || wildcard_key
                .as_ref()
                .is_some_and(|wk| guard.contains_key(*wk))
    }

    pub(crate) fn authenticate_at<F>(
        &self,
        session_scope_id: Option<&str>,
        target_key: Option<&str>,
        now: Instant,
        prompt: F,
    ) -> LocalAuthResponse
    where
        F: FnOnce() -> LocalAuthResponse,
    {
        let key = Self::lease_key(session_scope_id, target_key);
        let wildcard_key = Self::wildcard_lease_key(session_scope_id);
        if self.has_valid_lease(key.as_deref(), wildcard_key.as_deref(), now) {
            return LocalAuthResponse::ok();
        }

        let _prompt_guard = self.prompt_lock.lock().unwrap_or_else(|e| e.into_inner());
        if self.has_valid_lease(key.as_deref(), wildcard_key.as_deref(), now) {
            return LocalAuthResponse::ok();
        }

        let resp = prompt();
        if resp.ok {
            if let Some(k) = key {
                let mut guard = self.leases.lock().unwrap_or_else(|e| e.into_inner());
                guard.retain(|_, ts| now.saturating_duration_since(*ts) < GRACE_TTL);
                guard.insert(k, now);
            }
        }
        resp
    }

    pub fn clear_session(&self, session_scope_id: Option<&str>) {
        let mut guard = self.leases.lock().unwrap_or_else(|e| e.into_inner());
        match session_scope_id.map(str::trim).filter(|s| !s.is_empty()) {
            Some(sid) => {
                let prefix = format!("{sid}|");
                guard.retain(|k, _| !k.starts_with(&prefix));
            }
            None => guard.clear(),
        }
    }
}

fn env_truthy(name: &str) -> bool {
    std::env::var(name)
        .map(|v| matches!(v.trim(), "1" | "true" | "TRUE" | "yes" | "YES"))
        .unwrap_or(false)
}

pub(crate) fn parse_fake_local_auth(val: &str) -> Option<LocalAuthResponse> {
    match val.trim() {
        "allow" => Some(LocalAuthResponse::ok()),
        "cancel" => Some(LocalAuthResponse::err("canceled", None)),
        "fail" => Some(LocalAuthResponse::err("failed", None)),
        "not_configured" => Some(LocalAuthResponse::err("not_configured", None)),
        _ => None,
    }
}

fn fake_local_auth_override() -> Option<LocalAuthResponse> {
    if !(cfg!(test) || env_truthy("IWR_FAKE_CAPTURE")) {
        return None;
    }
    let val = std::env::var("IWR_FAKE_LOCAL_AUTH").ok()?;
    parse_fake_local_auth(&val)
}

#[cfg(target_os = "macos")]
fn platform_authenticate(reason: &str) -> LocalAuthResponse {
    macos::authenticate(reason)
}

#[cfg(windows)]
fn platform_authenticate(reason: &str) -> LocalAuthResponse {
    win32::authenticate(reason)
}

#[cfg(not(any(target_os = "macos", windows)))]
fn platform_authenticate(_reason: &str) -> LocalAuthResponse {
    use std::path::Path;
    use std::process::{Command, Stdio};

    let has_display = std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty())
        || std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty());
    if !has_display || !Path::new("/usr/bin/pkexec").exists() {
        return LocalAuthResponse::err("not_configured", None);
    }

    match Command::new("/usr/bin/pkexec")
        .arg("/usr/bin/true")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
    {
        Ok(st) if st.code() == Some(0) => LocalAuthResponse::ok(),
        Ok(st) if st.code() == Some(126) => LocalAuthResponse::err("canceled", None),
        Ok(st) if st.code() == Some(127) => LocalAuthResponse::err("not_configured", None),
        Ok(st) => LocalAuthResponse::err(
            "failed",
            Some(format!("pkexec exited with status {:?}", st.code())),
        ),
        Err(err) => LocalAuthResponse::err("failed", Some(err.to_string())),
    }
}
