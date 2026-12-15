use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

pub const UNATTENDED_IDLE_THRESHOLD_SECS: u64 = 60;
pub const RECENT_LOCAL_INPUT_THRESHOLD_SECS: u64 = 30;
const REMOTE_INPUT_NONE_SENTINEL: u64 = u64::MAX;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionAuthKind {
    /// `AuthApprove` where a local user interactively clicked Allow (`!auto_accept && !headless`).
    InteractiveApproval,
    /// `AuthPassword` where `used_temp_password == true`.
    TempPassword,
    /// `AuthPassword` with permanent password (`used_temp_password == false`),
    /// OR `AuthApprove` when `auto_accept == true`.
    UnattendedCredential,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionPrivacyContext {
    pub auth_kind: SessionAuthKind,
    pub host_locked: bool,
    pub display_asleep: bool,
    pub local_hid_idle_secs: Option<u64>,
}

/// Evaluates whether `PrivacyCurtainPolicy::Auto` should activate the privacy curtain
/// for an incoming control session given the host's presence signals.
pub fn evaluate_auto_privacy(ctx: &SessionPrivacyContext) -> bool {
    if ctx.auth_kind == SessionAuthKind::InteractiveApproval {
        return false;
    }
    if ctx.host_locked || ctx.display_asleep {
        return true;
    }
    match ctx.auth_kind {
        SessionAuthKind::InteractiveApproval => false,
        SessionAuthKind::TempPassword => false,
        SessionAuthKind::UnattendedCredential => match ctx.local_hid_idle_secs {
            Some(idle) if idle < UNATTENDED_IDLE_THRESHOLD_SECS => false,
            Some(_) | None => true,
        },
    }
}

/// Filters OS HID idle time against `iwRemote`'s own synthetic input (`SendInput` / `CGEventPost` / `wake_display`).
///
/// If the OS reports idle `< 60s` AND `iwRemote` injected synthetic input within `[0, raw + 3]s`,
/// no genuine local human input occurred after our synthetic input, so this returns `None`.
pub fn genuine_local_hid_idle_secs(
    raw_os_idle_secs: Option<u64>,
    since_last_remote_input_secs: Option<u64>,
) -> Option<u64> {
    let raw = raw_os_idle_secs?;
    if raw < UNATTENDED_IDLE_THRESHOLD_SECS {
        if let Some(rem) = since_last_remote_input_secs {
            if rem <= raw.saturating_add(3) {
                return None;
            }
        }
    }
    Some(raw)
}

/// Returns `true` iff genuine local physical input occurred within the last 30 seconds.
pub fn is_recent_genuine_local_input(
    raw_os_idle_secs: Option<u64>,
    since_last_remote_input_secs: Option<u64>,
) -> bool {
    matches!(
        genuine_local_hid_idle_secs(raw_os_idle_secs, since_last_remote_input_secs),
        Some(idle) if idle < RECENT_LOCAL_INPUT_THRESHOLD_SECS
    )
}

pub struct RemoteInputTracker {
    host_start: Instant,
    last_remote_input_ms: AtomicU64,
}

impl Default for RemoteInputTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl RemoteInputTracker {
    pub fn new() -> Self {
        Self {
            host_start: Instant::now(),
            last_remote_input_ms: AtomicU64::new(REMOTE_INPUT_NONE_SENTINEL),
        }
    }

    pub fn note_remote_input(&self) {
        let elapsed_ms = self
            .host_start
            .elapsed()
            .as_millis()
            .min(u128::from(REMOTE_INPUT_NONE_SENTINEL - 1)) as u64;
        self.last_remote_input_ms
            .store(elapsed_ms, Ordering::Release);
    }

    pub fn since_last_remote_input_ms(&self) -> Option<u64> {
        let last = self.last_remote_input_ms.load(Ordering::Acquire);
        if last == REMOTE_INPUT_NONE_SENTINEL {
            return None;
        }
        let now_ms = self
            .host_start
            .elapsed()
            .as_millis()
            .min(u128::from(REMOTE_INPUT_NONE_SENTINEL - 1)) as u64;
        Some(now_ms.saturating_sub(last))
    }

    pub fn since_last_remote_input_secs(&self) -> Option<u64> {
        self.since_last_remote_input_ms().map(|ms| ms / 1000)
    }
}

pub fn ensure_display_power_watcher() {
    #[cfg(windows)]
    win32_presence::ensure_started();
}

pub fn is_display_asleep_os() -> bool {
    #[cfg(target_os = "macos")]
    {
        macos_presence::is_display_asleep()
    }
    #[cfg(windows)]
    {
        win32_presence::is_display_asleep()
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        false
    }
}

pub fn raw_os_hid_idle_secs() -> Option<u64> {
    #[cfg(target_os = "macos")]
    {
        macos_presence::raw_hid_idle_secs_f64().map(|secs| secs.floor() as u64)
    }
    #[cfg(windows)]
    {
        win32_presence::raw_hid_idle_secs()
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        None
    }
}

#[cfg(target_os = "macos")]
pub(super) fn raw_os_hid_idle_secs_f64() -> Option<f64> {
    macos_presence::raw_hid_idle_secs_f64()
}

pub fn collect_session_privacy_context(
    simulated: bool,
    auth_kind: SessionAuthKind,
    host_locked: bool,
    since_last_remote_input_secs: Option<u64>,
) -> SessionPrivacyContext {
    if simulated {
        return SessionPrivacyContext {
            auth_kind,
            host_locked,
            display_asleep: false,
            local_hid_idle_secs: None,
        };
    }
    let display_asleep = is_display_asleep_os();
    let local_hid_idle_secs =
        genuine_local_hid_idle_secs(raw_os_hid_idle_secs(), since_last_remote_input_secs);
    SessionPrivacyContext {
        auth_kind,
        host_locked,
        display_asleep,
        local_hid_idle_secs,
    }
}

#[cfg(target_os = "macos")]
mod macos_presence {
    const K_CG_EVENT_SOURCE_STATE_HID_SYSTEM_STATE: i32 = 1;
    const K_CG_ANY_INPUT_EVENT_TYPE: u32 = !0u32;

    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGMainDisplayID() -> u32;
        fn CGDisplayIsAsleep(display: u32) -> u32;
        fn CGDisplayIsBuiltin(display: u32) -> u32;
        fn CGDisplayVendorNumber(display: u32) -> u32;
        fn CGDisplayModelNumber(display: u32) -> u32;
        fn CGGetActiveDisplayList(
            max_displays: u32,
            active_displays: *mut u32,
            display_count: *mut u32,
        ) -> i32;
        fn CGEventSourceSecondsSinceLastEventType(state_id: i32, event_type: u32) -> f64;
    }

    pub(super) fn is_display_asleep() -> bool {
        let mut displays = [0u32; 32];
        let mut count: u32 = 0;
        // SAFETY: [Category 8 — FFI] `displays` holds 32 `CGDirectDisplayID` slots matching `max_displays`.
        let rc = unsafe { CGGetActiveDisplayList(32, displays.as_mut_ptr(), &mut count) };
        if rc == 0 && count > 0 {
            let len = (count as usize).min(displays.len());
            let mut physical = Vec::with_capacity(len);
            for (idx, &id) in displays[..len].iter().enumerate() {
                // SAFETY: [Category 8 — FFI] CoreGraphics display property queries take `CGDirectDisplayID` by value.
                let (builtin, vendor_id, model_id) = unsafe {
                    (
                        CGDisplayIsBuiltin(id) != 0,
                        CGDisplayVendorNumber(id),
                        CGDisplayModelNumber(id),
                    )
                };
                let (_label, is_virtual) = iwr_capture::classify_macos_display_with_model(
                    id, idx, builtin, vendor_id, model_id, None,
                );
                if !is_virtual {
                    physical.push(id);
                }
            }
            // SAFETY: [Category 8 — FFI] `CGDisplayIsAsleep` takes valid `CGDirectDisplayID` by value.
            !physical.is_empty() && physical.into_iter().all(|id| unsafe { CGDisplayIsAsleep(id) != 0 })
        } else {
            // SAFETY: [Category 8 — FFI] `CGMainDisplayID` and `CGDisplayIsAsleep` are thread-safe.
            unsafe { CGDisplayIsAsleep(CGMainDisplayID()) != 0 }
        }
    }

    pub(super) fn raw_hid_idle_secs_f64() -> Option<f64> {
        // SAFETY: [Category 8 — FFI] `CGEventSourceSecondsSinceLastEventType` is thread-safe.
        let secs = unsafe {
            CGEventSourceSecondsSinceLastEventType(
                K_CG_EVENT_SOURCE_STATE_HID_SYSTEM_STATE,
                K_CG_ANY_INPUT_EVENT_TYPE,
            )
        };
        if secs.is_finite() && secs >= 0.0 {
            Some(secs)
        } else {
            None
        }
    }
}

#[cfg(windows)]
mod win32_presence {
    use std::mem::{size_of, zeroed};
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{mpsc, OnceLock};
    use std::time::Duration;

    use windows_sys::core::GUID;
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::System::Power::{
        RegisterPowerSettingNotification, POWERBROADCAST_SETTING,
    };
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, RegisterClassExW,
        TranslateMessage, DEVICE_NOTIFY_WINDOW_HANDLE, HWND_MESSAGE, MSG, PBT_POWERSETTINGCHANGE,
        WM_POWERBROADCAST, WNDCLASSEXW,
    };

    const GUID_CONSOLE_DISPLAY_STATE: GUID =
        GUID::from_u128(0x6fe69556_704a_47a0_8f24_c28d936fda47);

    const fn guid_eq(a: &GUID, b: &GUID) -> bool {
        a.data1 == b.data1
            && a.data2 == b.data2
            && a.data3 == b.data3
            && a.data4[0] == b.data4[0]
            && a.data4[1] == b.data4[1]
            && a.data4[2] == b.data4[2]
            && a.data4[3] == b.data4[3]
            && a.data4[4] == b.data4[4]
            && a.data4[5] == b.data4[5]
            && a.data4[6] == b.data4[6]
            && a.data4[7] == b.data4[7]
    }

    static DISPLAY_ASLEEP: AtomicBool = AtomicBool::new(false);
    static WATCHER_STARTED: OnceLock<()> = OnceLock::new();

    unsafe extern "system" fn power_watch_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            if msg == WM_POWERBROADCAST
                && wparam == PBT_POWERSETTINGCHANGE as usize
                && lparam != 0
            {
                // SAFETY: [Category 8 — FFI] `WM_POWERBROADCAST` with `PBT_POWERSETTINGCHANGE` passes
                // a valid `*const POWERBROADCAST_SETTING` in `lparam`.
                let pbs = unsafe { &*(lparam as *const POWERBROADCAST_SETTING) };
                if guid_eq(&pbs.PowerSetting, &GUID_CONSOLE_DISPLAY_STATE) && pbs.DataLength >= 4 {
                    // SAFETY: `DataLength >= 4` guarantees 4 readable bytes at `pbs.Data`.
                    let state = u32::from_le(unsafe {
                        core::ptr::read_unaligned(pbs.Data.as_ptr().cast::<u32>())
                    });
                    DISPLAY_ASLEEP.store(state == 0, Ordering::Release);
                }
            }
            // SAFETY: [Category 8 — FFI] Standard Win32 default window procedure fallback.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }))
        .unwrap_or(0)
    }

    pub(super) fn ensure_started() {
        WATCHER_STARTED.get_or_init(|| {
            let (ready_tx, ready_rx) = mpsc::channel();
            let spawn_res = std::thread::Builder::new()
                .name("iwr-win32-power-watch".to_string())
                .spawn(move || {
                    let mut class_name: Vec<u16> =
                        "IwrConsoleDisplayPowerWatch".encode_utf16().collect();
                    class_name.push(0);
                    // SAFETY: [Category 4/8 — FFI] Zeroed `WNDCLASSEXW` registered on this thread.
                    let hwnd = unsafe {
                        let mut wc: WNDCLASSEXW = zeroed();
                        wc.cbSize = size_of::<WNDCLASSEXW>() as u32;
                        wc.lpfnWndProc = Some(power_watch_wnd_proc);
                        wc.lpszClassName = class_name.as_ptr();
                        let _ = RegisterClassExW(&wc);
                        CreateWindowExW(
                            0,
                            class_name.as_ptr(),
                            class_name.as_ptr(),
                            0,
                            0,
                            0,
                            0,
                            0,
                            HWND_MESSAGE,
                            null_mut(),
                            null_mut(),
                            null(),
                        )
                    };
                    if hwnd.is_null() {
                        let _ = ready_tx.send(());
                        return;
                    }
                    // SAFETY: [Category 8 — FFI] Registers `hwnd` for console display power state events.
                    let hnotify = unsafe {
                        RegisterPowerSettingNotification(
                            hwnd.cast(),
                            &GUID_CONSOLE_DISPLAY_STATE,
                            DEVICE_NOTIFY_WINDOW_HANDLE,
                        )
                    };
                    let _ = ready_tx.send(());
                    if hnotify == 0 {
                        return;
                    }
                    // SAFETY: [Category 8 — FFI] Standard message pump on dedicated hidden watcher window.
                    unsafe {
                        let mut msg: MSG = zeroed();
                        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                            let _ = TranslateMessage(&msg);
                            let _ = DispatchMessageW(&msg);
                        }
                    }
                });
            if spawn_res.is_ok() {
                let _ = ready_rx.recv_timeout(Duration::from_millis(50));
            }
        });
    }

    pub(super) fn is_display_asleep() -> bool {
        ensure_started();
        DISPLAY_ASLEEP.load(Ordering::Acquire)
    }

    pub(super) fn raw_hid_idle_secs() -> Option<u64> {
        #[link(name = "kernel32")]
        extern "system" {
            fn GetTickCount() -> u32;
        }
        let mut lii = LASTINPUTINFO {
            cbSize: size_of::<LASTINPUTINFO>() as u32,
            dwTime: 0,
        };
        // SAFETY: [Category 8 — FFI] `cbSize` is initialized to `sizeof(LASTINPUTINFO)`.
        let ok = unsafe { GetLastInputInfo(&mut lii) };
        if ok == 0 {
            return None;
        }
        // SAFETY: [Category 8 — FFI] `GetTickCount` returns 32-bit monotonic ms since boot.
        let now_ticks = unsafe { GetTickCount() };
        Some(u64::from(now_ticks.wrapping_sub(lii.dwTime)) / 1000)
    }
}
