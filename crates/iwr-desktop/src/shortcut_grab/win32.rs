use std::mem::zeroed;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use tao::event_loop::EventLoopProxy;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_LWIN, VK_RCONTROL, VK_RMENU, VK_RSHIFT,
    VK_RWIN,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetAncestor, GetForegroundWindow, GetMessageW, IsChild,
    PostThreadMessageW, SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx, GA_ROOT,
    GA_ROOTOWNER, HHOOK, KBDLLHOOKSTRUCT, LLKHF_ALTDOWN, LLKHF_EXTENDED, LLKHF_INJECTED, MSG,
    WH_KEYBOARD_LL, WM_KEYDOWN, WM_KEYUP, WM_QUIT, WM_SYSKEYDOWN, WM_SYSKEYUP,
};

use super::{GrabDecision, GrabPlatform, NativeKeyInput, NativeModifierSnapshot, ShortcutGrabEngine};
use crate::ipc::DesktopUiCmd;

pub struct SyncTargetResult {
    pub active: bool,
    pub permission_missing: bool,
    pub platform_supported: bool,
    pub reset_webview_id: Option<String>,
}

struct WinHookState {
    engine: ShortcutGrabEngine,
    swallowed_win_left: bool,
    swallowed_win_right: bool,
    last_down_code: Option<&'static str>,
}

struct SharedWinHook {
    running: AtomicBool,
    escape_listen: AtomicBool,
    active_grab: AtomicBool,
    has_swallowed: AtomicBool,
    target_hwnd: AtomicIsize,
    thread_id: AtomicU32,
    target_webview_id: Mutex<Option<String>>,
    state: Mutex<WinHookState>,
    origin: Instant,
    proxy: EventLoopProxy<DesktopUiCmd>,
}

static ACTIVE_HOOK: Mutex<Option<Arc<SharedWinHook>>> = Mutex::new(None);

fn is_hwnd_or_descendant_foreground(hwnd: HWND) -> bool {
    if hwnd.is_null() {
        return false;
    }
    // SAFETY: Standard Win32 foreground/ancestry queries with non-null `hwnd`.
    unsafe {
        let fg = GetForegroundWindow();
        !fg.is_null()
            && (fg == hwnd
                || IsChild(hwnd, fg) != 0
                || GetAncestor(fg, GA_ROOT) == hwnd
                || GetAncestor(fg, GA_ROOTOWNER) == hwnd)
    }
}

fn async_vk_down(vk: u16) -> bool {
    // SAFETY: `GetAsyncKeyState` takes a Win32 virtual key code and returns its live bitmask.
    unsafe { (GetAsyncKeyState(i32::from(vk)) as u16 & 0x8000) != 0 }
}

fn win32_vk_to_dom_code(vk: u32, scan: u32, extended: bool) -> Option<&'static str> {
    Some(match vk {
        0x41 => "KeyA",
        0x42 => "KeyB",
        0x43 => "KeyC",
        0x44 => "KeyD",
        0x45 => "KeyE",
        0x46 => "KeyF",
        0x47 => "KeyG",
        0x48 => "KeyH",
        0x49 => "KeyI",
        0x4A => "KeyJ",
        0x4B => "KeyK",
        0x4C => "KeyL",
        0x4D => "KeyM",
        0x4E => "KeyN",
        0x4F => "KeyO",
        0x50 => "KeyP",
        0x51 => "KeyQ",
        0x52 => "KeyR",
        0x53 => "KeyS",
        0x54 => "KeyT",
        0x55 => "KeyU",
        0x56 => "KeyV",
        0x57 => "KeyW",
        0x58 => "KeyX",
        0x59 => "KeyY",
        0x5A => "KeyZ",
        0x30 => "Digit0",
        0x31 => "Digit1",
        0x32 => "Digit2",
        0x33 => "Digit3",
        0x34 => "Digit4",
        0x35 => "Digit5",
        0x36 => "Digit6",
        0x37 => "Digit7",
        0x38 => "Digit8",
        0x39 => "Digit9",
        0x09 => "Tab",
        0x0D => if extended { "NumpadEnter" } else { "Enter" },
        0x1B => "Escape",
        0x20 => "Space",
        0x08 => "Backspace",
        0x25 => "ArrowLeft",
        0x26 => "ArrowUp",
        0x27 => "ArrowRight",
        0x28 => "ArrowDown",
        0x2E => "Delete",
        0x24 => "Home",
        0x23 => "End",
        0x21 => "PageUp",
        0x22 => "PageDown",
        0x70 => "F1",
        0x71 => "F2",
        0x72 => "F3",
        0x73 => "F4",
        0x74 => "F5",
        0x75 => "F6",
        0x76 => "F7",
        0x77 => "F8",
        0x78 => "F9",
        0x79 => "F10",
        0x7A => "F11",
        0x7B => "F12",
        0xA0 => "ShiftLeft",
        0xA1 => "ShiftRight",
        0xA2 => "ControlLeft",
        0xA3 => "ControlRight",
        0xA4 => "AltLeft",
        0xA5 => "AltRight",
        0x5B => "MetaLeft",
        0x5C => "MetaRight",
        0xBC => "Comma",
        0xBE => "Period",
        0xBF => "Slash",
        0xC0 => "Backquote",
        0xBA => "Semicolon",
        0xDE => "Quote",
        0xDB => "BracketLeft",
        0xDD => "BracketRight",
        0xDC => "Backslash",
        0xBD => "Minus",
        0xBB => "Equal",
        _ => {
            // Fallback for generic VK_SHIFT/VK_CONTROL/VK_MENU if ever emitted without L/R split
            match (vk, scan, extended) {
                (0x10, 0x36, _) => "ShiftRight",
                (0x10, _, _) => "ShiftLeft",
                (0x11, _, true) => "ControlRight",
                (0x11, _, false) => "ControlLeft",
                (0x12, _, true) => "AltRight",
                (0x12, _, false) => "AltLeft",
                _ => return None,
            }
        }
    })
}

unsafe extern "system" fn ll_keyboard_proc(n_code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if n_code < 0 || lparam == 0 {
        return unsafe { CallNextHookEx(null_mut(), n_code, wparam, lparam) };
    }

    let swallow = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let shared = {
            let Ok(guard) = ACTIVE_HOOK.try_lock() else {
                return false;
            };
            guard.clone()
        };
        let Some(shared) = shared else {
            return false;
        };

        let escape_listen = shared.escape_listen.load(Ordering::Acquire);
        let active_grab = shared.active_grab.load(Ordering::Acquire);
        let has_swallowed = shared.has_swallowed.load(Ordering::Acquire);
        if !escape_listen && !active_grab && !has_swallowed {
            return false;
        }

        // SAFETY: `n_code >= 0` and `lparam != 0` guarantees a valid `KBDLLHOOKSTRUCT` pointer.
        let kb = unsafe { *(lparam as *const KBDLLHOOKSTRUCT) };
        if (kb.flags & LLKHF_INJECTED) != 0 {
            return false;
        }

        let msg = wparam as u32;
        let down = match msg {
            WM_KEYDOWN | WM_SYSKEYDOWN => true,
            WM_KEYUP | WM_SYSKEYUP => false,
            _ => return false,
        };

        let hwnd = shared.target_hwnd.load(Ordering::Acquire) as HWND;
        let viewer_fg = !hwnd.is_null() && is_hwnd_or_descendant_foreground(hwnd);
        if !viewer_fg && (down || !has_swallowed) {
            return false;
        }

        let extended = (kb.flags & LLKHF_EXTENDED) != 0;
        let Some(code) = win32_vk_to_dom_code(kb.vkCode, kb.scanCode, extended) else {
            return false;
        };

        let shift_l = async_vk_down(VK_LSHIFT);
        let shift_r = async_vk_down(VK_RSHIFT);
        let ctrl_l = async_vk_down(VK_LCONTROL);
        let ctrl_r = async_vk_down(VK_RCONTROL);
        let alt_l = async_vk_down(VK_LMENU);
        let alt_r = async_vk_down(VK_RMENU);
        let alt_flag = (kb.flags & LLKHF_ALTDOWN) != 0;

        let now_ms = u64::try_from(shared.origin.elapsed().as_millis()).unwrap_or(u64::MAX);

        let (decision, webview_id) = {
            let Ok(mut st) = shared.state.try_lock() else {
                return false;
            };

            let meta_l = st.swallowed_win_left || async_vk_down(VK_LWIN);
            let meta_r = st.swallowed_win_right || async_vk_down(VK_RWIN);

            // Include the key currently transitioning if it is a modifier so snapshot matches live state
            let mods = NativeModifierSnapshot {
                shift: shift_l || shift_r || (down && matches!(code, "ShiftLeft" | "ShiftRight")),
                ctrl: ctrl_l || ctrl_r || (down && matches!(code, "ControlLeft" | "ControlRight")),
                alt: alt_l
                    || alt_r
                    || alt_flag
                    || (down && matches!(code, "AltLeft" | "AltRight")),
                meta: meta_l || meta_r || (down && matches!(code, "MetaLeft" | "MetaRight")),
                shift_right: shift_r || (down && code == "ShiftRight"),
                ctrl_right: ctrl_r || (down && code == "ControlRight"),
                alt_right: alt_r || (down && code == "AltRight"),
                meta_right: meta_r || (down && code == "MetaRight"),
            };

            let repeat = down && st.last_down_code == Some(code);
            if down {
                st.last_down_code = Some(code);
            } else if st.last_down_code == Some(code) {
                st.last_down_code = None;
            }

            let decision = st.engine.handle_key_event(NativeKeyInput {
                escape_listen: escape_listen && viewer_fg,
                active_grab: active_grab && viewer_fg,
                now_ms,
                code,
                down,
                repeat,
                mods,
            });

            // Track swallowed Win key state locally since swallowing VK_LWIN/VK_RWIN prevents
            // Windows from updating GetAsyncKeyState for those keys.
            if matches!(decision, GrabDecision::SwallowAndEmit(_)) {
                match code {
                    "MetaLeft" => st.swallowed_win_left = down,
                    "MetaRight" => st.swallowed_win_right = down,
                    _ => {}
                }
            } else if matches!(decision, GrabDecision::ToggleEscapeAndReset) {
                st.swallowed_win_left = false;
                st.swallowed_win_right = false;
            } else if !down {
                match code {
                    "MetaLeft" => st.swallowed_win_left = false,
                    "MetaRight" => st.swallowed_win_right = false,
                    _ => {}
                }
            }

            shared
                .has_swallowed
                .store(st.engine.has_swallowed_keys(), Ordering::Release);
            let wid = shared
                .target_webview_id
                .try_lock()
                .ok()
                .and_then(|g| g.clone());
            (decision, wid)
        };

        match decision {
            GrabDecision::PassThrough { sync_events } => {
                if !sync_events.is_empty() {
                    if let Some(wid) = webview_id {
                        let _ = shared.proxy.send_event(DesktopUiCmd::ViewerNativeKeyBatch {
                            webview_id: wid,
                            events: sync_events,
                        });
                    }
                }
                false
            }
            GrabDecision::SwallowAndEmit(events) => {
                if let Some(wid) = webview_id {
                    let _ = shared.proxy.send_event(DesktopUiCmd::ViewerNativeKeyBatch {
                        webview_id: wid,
                        events,
                    });
                }
                true
            }
            GrabDecision::ToggleEscapeAndReset => {
                if let Some(wid) = webview_id {
                    let _ = shared
                        .proxy
                        .send_event(DesktopUiCmd::ShortcutGrabEscapeToggled { webview_id: wid });
                }
                false
            }
        }
    }))
    .unwrap_or(false);

    if swallow {
        1
    } else {
        unsafe { CallNextHookEx(null_mut(), n_code, wparam, lparam) }
    }
}

fn run_win_hook_thread(shared: Arc<SharedWinHook>, ready_tx: mpsc::Sender<bool>) {
    // SAFETY: `GetCurrentThreadId` and `SetWindowsHookExW(WH_KEYBOARD_LL, ...)` run on this
    // dedicated Win32 message-pump thread and are cleaned up before exit.
    let tid = unsafe { GetCurrentThreadId() };
    shared.thread_id.store(tid, Ordering::Release);

    let hhook: HHOOK = unsafe {
        SetWindowsHookExW(WH_KEYBOARD_LL, Some(ll_keyboard_proc), null_mut(), 0)
    };
    if hhook.is_null() {
        shared.running.store(false, Ordering::Release);
        let _ = ready_tx.send(false);
        return;
    }

    let _ = ready_tx.send(true);
    // SAFETY: Standard Win32 message loop required for `WH_KEYBOARD_LL` dispatch until `WM_QUIT`.
    unsafe {
        let mut msg: MSG = zeroed();
        while shared.running.load(Ordering::Acquire) {
            let ret = GetMessageW(&mut msg, null_mut(), 0, 0);
            if ret <= 0 {
                break;
            }
            let _ = TranslateMessage(&msg);
            let _ = DispatchMessageW(&msg);
        }
        let _ = UnhookWindowsHookEx(hhook);
    }
    shared.running.store(false, Ordering::Release);
    shared.thread_id.store(0, Ordering::Release);
}

pub struct NativeShortcutGrabController {
    shared: Arc<SharedWinHook>,
    thread: Option<JoinHandle<()>>,
    was_active_webview: Option<String>,
}

impl NativeShortcutGrabController {
    pub fn new(proxy: EventLoopProxy<DesktopUiCmd>) -> Self {
        Self {
            shared: Arc::new(SharedWinHook {
                running: AtomicBool::new(false),
                escape_listen: AtomicBool::new(false),
                active_grab: AtomicBool::new(false),
                has_swallowed: AtomicBool::new(false),
                target_hwnd: AtomicIsize::new(0),
                thread_id: AtomicU32::new(0),
                target_webview_id: Mutex::new(None),
                state: Mutex::new(WinHookState {
                    engine: ShortcutGrabEngine::new(GrabPlatform::Windows),
                    swallowed_win_left: false,
                    swallowed_win_right: false,
                    last_down_code: None,
                }),
                origin: Instant::now(),
                proxy,
            }),
            thread: None,
            was_active_webview: None,
        }
    }

    fn ensure_hook_started(&mut self) -> bool {
        if self.thread.is_some() && self.shared.running.load(Ordering::Acquire) {
            return true;
        }
        self.stop_thread_only();
        *ACTIVE_HOOK.lock().unwrap_or_else(|e| e.into_inner()) = Some(self.shared.clone());
        self.shared.running.store(true, Ordering::Release);
        let (ready_tx, ready_rx) = mpsc::channel();
        let thread_shared = self.shared.clone();
        let Ok(handle) = std::thread::Builder::new()
            .name("iwr-shortcut-grab-ll".to_string())
            .spawn(move || run_win_hook_thread(thread_shared, ready_tx))
        else {
            self.shared.running.store(false, Ordering::Release);
            *ACTIVE_HOOK.lock().unwrap_or_else(|e| e.into_inner()) = None;
            return false;
        };
        let ok = ready_rx
            .recv_timeout(Duration::from_millis(500))
            .unwrap_or(false);
        if ok {
            self.thread = Some(handle);
            true
        } else {
            self.shared.running.store(false, Ordering::Release);
            let tid = self.shared.thread_id.load(Ordering::Acquire);
            if tid != 0 {
                // SAFETY: Posting `WM_QUIT` wakes `GetMessageW` on the hook thread.
                unsafe {
                    let _ = PostThreadMessageW(tid, WM_QUIT, 0, 0);
                }
            }
            let _ = handle.join();
            *ACTIVE_HOOK.lock().unwrap_or_else(|e| e.into_inner()) = None;
            false
        }
    }

    fn stop_thread_only(&mut self) {
        self.shared.running.store(false, Ordering::Release);
        self.shared.escape_listen.store(false, Ordering::Release);
        self.shared.active_grab.store(false, Ordering::Release);
        let tid = self.shared.thread_id.load(Ordering::Acquire);
        if tid != 0 {
            // SAFETY: Posting `WM_QUIT` cleanly terminates the hook thread's `GetMessageW` loop.
            unsafe {
                let _ = PostThreadMessageW(tid, WM_QUIT, 0, 0);
            }
        }
        if let Some(handle) = self.thread.take() {
            if std::thread::current().id() != handle.thread().id() {
                let _ = handle.join();
            }
        }
        let mut active = ACTIVE_HOOK.lock().unwrap_or_else(|e| e.into_inner());
        if active
            .as_ref()
            .is_some_and(|cur| Arc::ptr_eq(cur, &self.shared))
        {
            *active = None;
        }
    }

    pub fn sync_target(
        &mut self,
        webview_id: Option<&str>,
        window_handle: isize,
        escape_listen: bool,
        active_grab: bool,
    ) -> SyncTargetResult {
        let prev_active = self.was_active_webview.clone();
        let target_changed = prev_active.as_deref() != webview_id;

        let mut reset_webview_id = None;
        if let Some(prev_id) = prev_active {
            if target_changed || !active_grab {
                let had_keys = {
                    let mut st = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
                    st.swallowed_win_left = false;
                    st.swallowed_win_right = false;
                    st.last_down_code = None;
                    st.engine.reset()
                };
                self.shared.has_swallowed.store(false, Ordering::Release);
                if had_keys {
                    reset_webview_id = Some(prev_id);
                }
            }
        }

        let Some(wid) = webview_id else {
            self.shared.escape_listen.store(false, Ordering::Release);
            self.shared.active_grab.store(false, Ordering::Release);
            self.shared.target_hwnd.store(0, Ordering::Release);
            *self
                .shared
                .target_webview_id
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = None;
            self.was_active_webview = None;
            return SyncTargetResult {
                active: false,
                permission_missing: false,
                platform_supported: true,
                reset_webview_id,
            };
        };

        if !escape_listen {
            self.shared.escape_listen.store(false, Ordering::Release);
            self.shared.active_grab.store(false, Ordering::Release);
            self.shared
                .target_hwnd
                .store(window_handle, Ordering::Release);
            *self
                .shared
                .target_webview_id
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = Some(wid.to_string());
            self.was_active_webview = None;
            return SyncTargetResult {
                active: false,
                permission_missing: false,
                platform_supported: true,
                reset_webview_id,
            };
        }

        if !self.ensure_hook_started() {
            self.was_active_webview = None;
            return SyncTargetResult {
                active: false,
                permission_missing: false,
                platform_supported: true,
                reset_webview_id,
            };
        }

        self.shared
            .target_hwnd
            .store(window_handle, Ordering::Release);
        *self
            .shared
            .target_webview_id
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(wid.to_string());
        self.shared.escape_listen.store(true, Ordering::Release);
        self.shared
            .active_grab
            .store(active_grab, Ordering::Release);
        self.was_active_webview = active_grab.then(|| wid.to_string());

        SyncTargetResult {
            active: active_grab,
            permission_missing: false,
            platform_supported: true,
            reset_webview_id,
        }
    }

    pub fn stop(&mut self) {
        self.was_active_webview = None;
        self.stop_thread_only();
    }
}

impl Drop for NativeShortcutGrabController {
    fn drop(&mut self) {
        self.stop();
    }
}
