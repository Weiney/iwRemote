#[cfg(windows)]
mod win32;
#[cfg(windows)]
mod win32_pipe;
#[cfg(any(windows, test))]
mod worker_proto;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WinlogonServiceStatus {
    pub supported: bool,
    pub installed: bool,
    pub running: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

pub fn query_service_status() -> WinlogonServiceStatus {
    #[cfg(windows)]
    {
        win32::query_service_status()
    }
    #[cfg(not(windows))]
    {
        WinlogonServiceStatus {
            supported: false,
            installed: false,
            running: false,
            error: None,
        }
    }
}

pub fn install_service_elevated() -> WinlogonServiceStatus {
    #[cfg(windows)]
    {
        win32::install_service_elevated()
    }
    #[cfg(not(windows))]
    {
        WinlogonServiceStatus {
            supported: false,
            installed: false,
            running: false,
            error: Some("Winlogon service is only supported on Windows.".to_string()),
        }
    }
}

pub fn run_install_service() -> i32 {
    #[cfg(windows)]
    {
        win32::run_install_service()
    }
    #[cfg(not(windows))]
    {
        1
    }
}

pub fn run_service_dispatcher() -> i32 {
    #[cfg(windows)]
    {
        win32::run_service_dispatcher()
    }
    #[cfg(not(windows))]
    {
        1
    }
}

pub fn run_session_worker(session_id: u32) -> i32 {
    #[cfg(windows)]
    {
        win32_pipe::run_session_worker(session_id)
    }
    #[cfg(not(windows))]
    {
        let _ = session_id;
        1
    }
}

pub fn auto_install_service_if_elevated() {
    #[cfg(windows)]
    {
        win32::auto_install_service_if_elevated();
    }
}
