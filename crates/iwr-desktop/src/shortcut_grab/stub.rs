use tao::event_loop::EventLoopProxy;

use crate::ipc::DesktopUiCmd;

pub struct SyncTargetResult {
    pub active: bool,
    pub permission_missing: bool,
    pub platform_supported: bool,
    pub reset_webview_id: Option<String>,
}

pub struct NativeShortcutGrabController;

impl NativeShortcutGrabController {
    pub fn new(_proxy: EventLoopProxy<DesktopUiCmd>) -> Self {
        Self
    }

    pub fn sync_target(
        &mut self,
        _webview_id: Option<&str>,
        _window_handle: isize,
        _escape_listen: bool,
        _active_grab: bool,
    ) -> SyncTargetResult {
        SyncTargetResult {
            active: false,
            permission_missing: false,
            platform_supported: false,
            reset_webview_id: None,
        }
    }

    pub fn stop(&mut self) {}
}
