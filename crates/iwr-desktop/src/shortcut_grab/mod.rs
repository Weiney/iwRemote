#![cfg_attr(not(any(target_os = "macos", target_os = "windows")), allow(dead_code))]

use serde::Serialize;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
mod stub;
#[cfg(target_os = "windows")]
mod win32;

#[cfg(target_os = "macos")]
pub use macos::NativeShortcutGrabController;
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub use stub::NativeShortcutGrabController;
#[cfg(target_os = "windows")]
pub use win32::NativeShortcutGrabController;

pub const DOUBLE_TAP_WINDOW_MS: u64 = 400;
pub const MAX_ESCAPE_TAP_HOLD_MS: u64 = 350;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrabPlatform {
    Macos,
    Windows,
    Unsupported,
}

impl GrabPlatform {
    pub const fn current() -> Self {
        #[cfg(target_os = "macos")]
        {
            Self::Macos
        }
        #[cfg(target_os = "windows")]
        {
            Self::Windows
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            Self::Unsupported
        }
    }

    pub const fn is_supported(self) -> bool {
        matches!(self, Self::Macos | Self::Windows)
    }

    pub const fn escape_code(self) -> Option<&'static str> {
        match self {
            Self::Macos => Some("AltRight"),
            Self::Windows => Some("ControlRight"),
            Self::Unsupported => None,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeModifierSnapshot {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub meta: bool,
    pub shift_right: bool,
    pub ctrl_right: bool,
    pub alt_right: bool,
    pub meta_right: bool,
}

impl NativeModifierSnapshot {
    pub fn any_other_modifier_besides_alt_right(&self) -> bool {
        self.shift || self.ctrl || self.meta || (self.alt && !self.alt_right)
    }

    pub fn any_other_modifier_besides_ctrl_right(&self) -> bool {
        self.shift || self.alt || self.meta || (self.ctrl && !self.ctrl_right)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum NativeKeyPayload {
    Kd {
        code: String,
        repeat: bool,
        mods: NativeModifierSnapshot,
    },
    Ku {
        code: String,
        mods: NativeModifierSnapshot,
    },
    Reset,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShortcutGrabStatus {
    pub active: bool,
    pub enabled: bool,
    pub paused_by_escape: bool,
    pub permission_missing: bool,
    pub platform_supported: bool,
}

#[derive(Debug, Clone, Default)]
pub struct DoubleTapEscapeDetector {
    holding: bool,
    down_at_ms: Option<u64>,
    dirtied: bool,
    last_clean_tap_ms: Option<u64>,
}

impl DoubleTapEscapeDetector {
    pub const fn new() -> Self {
        Self {
            holding: false,
            down_at_ms: None,
            dirtied: false,
            last_clean_tap_ms: None,
        }
    }

    pub fn reset(&mut self) {
        self.holding = false;
        self.down_at_ms = None;
        self.dirtied = false;
        self.last_clean_tap_ms = None;
    }

    /// Cancels any in-flight or pending first tap whenever another key or modifier is pressed.
    pub fn on_other_activity(&mut self) {
        if self.holding {
            self.dirtied = true;
        }
        self.last_clean_tap_ms = None;
    }

    /// Processes a press/release transition of the designated escape modifier key
    /// (`AltRight` on macOS, `ControlRight` on Windows). Returns `true` when two
    /// clean isolated taps occur within [`DOUBLE_TAP_WINDOW_MS`].
    pub fn on_target_key(&mut self, now_ms: u64, down: bool, other_mod_held: bool) -> bool {
        if other_mod_held {
            self.on_other_activity();
            if !down {
                self.holding = false;
                self.down_at_ms = None;
                self.dirtied = false;
            }
            return false;
        }
        if down {
            if !self.holding {
                self.holding = true;
                self.down_at_ms = Some(now_ms);
                self.dirtied = false;
            }
            return false;
        }
        if !self.holding {
            return false;
        }
        self.holding = false;
        let down_at = self.down_at_ms.take();
        let was_dirtied = self.dirtied;
        self.dirtied = false;

        let Some(pressed_ms) = down_at else {
            return false;
        };
        if was_dirtied || now_ms.saturating_sub(pressed_ms) > MAX_ESCAPE_TAP_HOLD_MS {
            self.last_clean_tap_ms = None;
            return false;
        }
        if let Some(prev_tap_ms) = self.last_clean_tap_ms {
            if now_ms.saturating_sub(prev_tap_ms) <= DOUBLE_TAP_WINDOW_MS {
                self.last_clean_tap_ms = None;
                return true;
            }
        }
        self.last_clean_tap_ms = Some(now_ms);
        false
    }
}

/// Selective macOS shortcut matcher.
/// Swallows ONLY OS-reserved hotkeys and iwRemote app-menu accelerators while leaving
/// ordinary typing keys and CJK IME composition untouched.
pub fn should_swallow_macos(code: &str, mods: &NativeModifierSnapshot) -> bool {
    // OS Mission Control / Spaces switching: Ctrl + ArrowLeft/Right/Up/Down
    if mods.ctrl
        && !mods.meta
        && !mods.alt
        && matches!(code, "ArrowLeft" | "ArrowRight" | "ArrowUp" | "ArrowDown")
    {
        return true;
    }

    if !mods.meta {
        return false;
    }

    // OS system hotkeys with Cmd
    match code {
        // Cmd+Tab / Cmd+Shift+Tab (Dock App Switcher)
        "Tab" if !mods.ctrl && !mods.alt => true,
        // Cmd+Space / Cmd+Opt+Space / Cmd+Ctrl+Space (Spotlight / Finder Search / Emoji)
        "Space" if !mods.shift => true,
        // Cmd+` / Cmd+~ (Window cycling within app)
        "Backquote" if !mods.ctrl && !mods.alt => true,
        // App menu accelerators in `build_main_menu()` (`crates/iwr-desktop/src/windows.rs`):
        // Cmd+Q (Quit) & Cmd+Ctrl+Q (Lock Screen)
        "KeyQ" if !mods.shift && !mods.alt => true,
        // Cmd+W (Close Window), Cmd+Opt+W, Cmd+Shift+W
        "KeyW" if !mods.ctrl => true,
        // Cmd+H (Hide), Cmd+Opt+H (Hide Others)
        "KeyH" if !mods.shift && !mods.ctrl => true,
        // Cmd+M (Minimize), Cmd+Opt+M
        "KeyM" if !mods.shift && !mods.ctrl => true,
        // Cmd+, (Settings)
        "Comma" if !mods.shift && !mods.alt && !mods.ctrl => true,
        // Cmd+1/2/3 (App view navigation)
        "Digit1" | "Digit2" | "Digit3" if !mods.shift && !mods.alt && !mods.ctrl => true,
        _ => false,
    }
}

/// Selective Windows shortcut matcher.
/// Swallows ONLY OS-reserved hotkeys (`Alt+Tab`, `Alt+Esc`, `Alt+F4`, `Ctrl+Esc`, `Ctrl+Shift+Esc`,
/// and `Win` / `Win+*` combos) while leaving ordinary typing keys and CJK IME composition untouched.
pub fn should_swallow_windows(code: &str, mods: &NativeModifierSnapshot) -> bool {
    // Standalone or chorded Left/Right Win key — swallowing down/up prevents local Start Menu popup
    if matches!(code, "MetaLeft" | "MetaRight") {
        return true;
    }
    // Any key pressed while Win is held (Win+D/E/R/S/Tab/Arrows/etc.)
    if mods.meta {
        return true;
    }
    // Alt+Tab, Alt+Shift+Tab, Alt+Esc, Alt+Shift+Esc, Alt+F4
    if mods.alt && !mods.ctrl && matches!(code, "Tab" | "Escape" | "F4") {
        return true;
    }
    // Ctrl+Esc (Start Menu) & Ctrl+Shift+Esc (Task Manager)
    mods.ctrl && !mods.alt && code == "Escape"
}

pub fn should_swallow_for_platform(
    platform: GrabPlatform,
    code: &str,
    mods: &NativeModifierSnapshot,
) -> bool {
    match platform {
        GrabPlatform::Macos => should_swallow_macos(code, mods),
        GrabPlatform::Windows => should_swallow_windows(code, mods),
        GrabPlatform::Unsupported => false,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GrabDecision {
    /// Pass event through to OS/WebView unchanged, optionally emitting idempotent
    /// modifier-release synchronization events to JS so remote modifiers never stick.
    PassThrough {
        sync_events: Vec<NativeKeyPayload>,
    },
    /// Swallow event at OS level and deliver these payloads to Viewer JS.
    SwallowAndEmit(Vec<NativeKeyPayload>),
    /// Escape hatch double-tap detected: toggle `paused_by_escape` and emit a clean reset.
    ToggleEscapeAndReset,
}

#[derive(Debug, Clone)]
pub struct ShortcutGrabEngine {
    platform: GrabPlatform,
    swallowed_keys: Vec<String>,
    chord_mods_used: bool,
    escape: DoubleTapEscapeDetector,
}

#[derive(Debug, Clone, Copy)]
pub struct NativeKeyInput<'a> {
    pub escape_listen: bool,
    pub active_grab: bool,
    pub now_ms: u64,
    pub code: &'a str,
    pub down: bool,
    pub repeat: bool,
    pub mods: NativeModifierSnapshot,
}

impl ShortcutGrabEngine {
    pub fn new(platform: GrabPlatform) -> Self {
        Self {
            platform,
            swallowed_keys: Vec::new(),
            chord_mods_used: false,
            escape: DoubleTapEscapeDetector::new(),
        }
    }

    pub fn has_swallowed_keys(&self) -> bool {
        !self.swallowed_keys.is_empty() || self.chord_mods_used
    }

    /// Resets swallowed key tracking and escape state. Returns `true` if any swallowed
    /// keys or active chord modifiers were cleared (caller should emit `NativeKeyPayload::Reset`).
    pub fn reset(&mut self) -> bool {
        let had = !self.swallowed_keys.is_empty() || self.chord_mods_used;
        self.swallowed_keys.clear();
        self.chord_mods_used = false;
        self.escape.reset();
        had
    }

    fn is_modifier_code(code: &str) -> bool {
        matches!(
            code,
            "MetaLeft"
                | "MetaRight"
                | "AltLeft"
                | "AltRight"
                | "ControlLeft"
                | "ControlRight"
                | "ShiftLeft"
                | "ShiftRight"
        )
    }

    /// Processes a physical key or modifier transition.
    pub fn handle_key_event(&mut self, input: NativeKeyInput<'_>) -> GrabDecision {
        let NativeKeyInput {
            escape_listen,
            active_grab,
            now_ms,
            code,
            down,
            repeat,
            mods,
        } = input;
        // 1. Escape hatch detection (double-tap Right Option on macOS, Right Ctrl on Windows)
        if escape_listen {
            if self.platform.escape_code() == Some(code) {
                if !repeat {
                    let other_mod = match self.platform {
                        GrabPlatform::Macos => mods.any_other_modifier_besides_alt_right(),
                        GrabPlatform::Windows => mods.any_other_modifier_besides_ctrl_right(),
                        GrabPlatform::Unsupported => true,
                    };
                    if self.escape.on_target_key(now_ms, down, other_mod) {
                        self.swallowed_keys.clear();
                        self.chord_mods_used = false;
                        return GrabDecision::ToggleEscapeAndReset;
                    }
                }
            } else if down {
                self.escape.on_other_activity();
            }
        } else {
            self.escape.reset();
        }

        // 2. Paired release for any key whose KeyDown we previously swallowed — even if
        // grab was turned off mid-chord or modifiers were released first.
        if !down {
            if let Some(pos) = self.swallowed_keys.iter().position(|k| k == code) {
                self.swallowed_keys.remove(pos);
                return GrabDecision::SwallowAndEmit(vec![NativeKeyPayload::Ku {
                    code: code.to_string(),
                    mods,
                }]);
            }
            // If a non-swallowed modifier (e.g. MetaLeft / AltLeft / ControlLeft) was held
            // during a swallowed chord and is now released, pass it through to OS/WebView
            // AND emit an idempotent `ku` sync to JS so WebKit/WebView2 drop-keyup quirks
            // can never leave remote Cmd+Tab / Alt+Tab stuck open.
            if self.chord_mods_used && Self::is_modifier_code(code) {
                if !mods.meta && !mods.alt && !mods.ctrl && !mods.shift {
                    self.chord_mods_used = false;
                }
                return GrabDecision::PassThrough {
                    sync_events: vec![NativeKeyPayload::Ku {
                        code: code.to_string(),
                        mods,
                    }],
                };
            }
            return GrabDecision::PassThrough {
                sync_events: Vec::new(),
            };
        }

        // 3. Key-down when grab is inactive: pass through cleanly.
        if !active_grab {
            return GrabDecision::PassThrough {
                sync_events: Vec::new(),
            };
        }

        // 4. Key-down when grab is active: selectively swallow OS + App menu shortcuts only.
        if should_swallow_for_platform(self.platform, code, &mods) {
            if !self.swallowed_keys.iter().any(|k| k == code) {
                self.swallowed_keys.push(code.to_string());
            }
            if !Self::is_modifier_code(code) && (mods.meta || mods.alt || mods.ctrl) {
                self.chord_mods_used = true;
            }
            return GrabDecision::SwallowAndEmit(vec![NativeKeyPayload::Kd {
                code: code.to_string(),
                repeat,
                mods,
            }]);
        }

        GrabDecision::PassThrough {
            sync_events: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mods_cmd() -> NativeModifierSnapshot {
        NativeModifierSnapshot {
            meta: true,
            ..Default::default()
        }
    }

    fn mods_alt() -> NativeModifierSnapshot {
        NativeModifierSnapshot {
            alt: true,
            ..Default::default()
        }
    }

    fn mods_ctrl() -> NativeModifierSnapshot {
        NativeModifierSnapshot {
            ctrl: true,
            ..Default::default()
        }
    }

    fn mods_win() -> NativeModifierSnapshot {
        NativeModifierSnapshot {
            meta: true,
            ..Default::default()
        }
    }

    #[test]
    fn macos_matcher_swallows_os_and_menu_shortcuts_but_preserves_typing_and_clipboard() {
        // OS hotkeys
        assert!(should_swallow_macos("Tab", &mods_cmd()));
        assert!(should_swallow_macos(
            "Tab",
            &NativeModifierSnapshot {
                meta: true,
                shift: true,
                ..Default::default()
            }
        ));
        assert!(should_swallow_macos("Space", &mods_cmd()));
        assert!(should_swallow_macos(
            "Space",
            &NativeModifierSnapshot {
                meta: true,
                alt: true,
                ..Default::default()
            }
        ));
        assert!(should_swallow_macos("Backquote", &mods_cmd()));
        for arrow in ["ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown"] {
            assert!(should_swallow_macos(arrow, &mods_ctrl()));
        }

        // App menu accelerators
        for key in ["KeyQ", "KeyW", "KeyH", "KeyM", "Comma", "Digit1", "Digit2", "Digit3"] {
            assert!(should_swallow_macos(key, &mods_cmd()), "expected Cmd+{key} swallowed");
        }
        assert!(should_swallow_macos(
            "KeyH",
            &NativeModifierSnapshot {
                meta: true,
                alt: true,
                ..Default::default()
            }
        ));

        // Ordinary typing / IME keys MUST NOT be swallowed
        let bare = NativeModifierSnapshot::default();
        for key in ["KeyA", "KeyZ", "Space", "Enter", "Backspace", "Tab", "ArrowLeft", "Digit1"] {
            assert!(!should_swallow_macos(key, &bare), "bare {key} must pass through for IME");
        }
        // Shift+Letter for uppercase typing MUST NOT be swallowed
        let shift = NativeModifierSnapshot {
            shift: true,
            ..Default::default()
        };
        assert!(!should_swallow_macos("KeyA", &shift));
        // Cmd+C/V/X/A/Z stay on DOM path so Viewer clipboard sync continues working
        for key in ["KeyC", "KeyV", "KeyX", "KeyA", "KeyZ"] {
            assert!(!should_swallow_macos(key, &mods_cmd()), "Cmd+{key} must remain on DOM path");
        }
    }

    #[test]
    fn windows_matcher_swallows_alt_tab_win_and_escape_combos_but_preserves_ime() {
        assert!(should_swallow_windows("Tab", &mods_alt()));
        assert!(should_swallow_windows(
            "Tab",
            &NativeModifierSnapshot {
                alt: true,
                shift: true,
                ..Default::default()
            }
        ));
        assert!(should_swallow_windows("Escape", &mods_alt()));
        assert!(should_swallow_windows("F4", &mods_alt()));
        assert!(should_swallow_windows("Escape", &mods_ctrl()));
        assert!(should_swallow_windows(
            "Escape",
            &NativeModifierSnapshot {
                ctrl: true,
                shift: true,
                ..Default::default()
            }
        ));
        assert!(should_swallow_windows("MetaLeft", &NativeModifierSnapshot::default()));
        assert!(should_swallow_windows("MetaRight", &NativeModifierSnapshot::default()));
        assert!(should_swallow_windows("KeyE", &mods_win()));
        assert!(should_swallow_windows("KeyD", &mods_win()));

        // Ordinary typing / IME / Ctrl+C/V MUST NOT be swallowed
        let bare = NativeModifierSnapshot::default();
        for key in ["KeyA", "Space", "Enter", "Backspace", "Tab", "Escape"] {
            assert!(!should_swallow_windows(key, &bare));
        }
        for key in ["KeyC", "KeyV", "KeyA", "KeyZ"] {
            assert!(!should_swallow_windows(key, &mods_ctrl()));
        }
    }

    fn key_in(
        escape_listen: bool,
        active_grab: bool,
        now_ms: u64,
        code: &str,
        down: bool,
        mods: NativeModifierSnapshot,
    ) -> NativeKeyInput<'_> {
        NativeKeyInput {
            escape_listen,
            active_grab,
            now_ms,
            code,
            down,
            repeat: false,
            mods,
        }
    }

    #[test]
    fn swallowed_keys_pair_release_even_after_modifier_release_or_grab_pause() {
        let mut engine = ShortcutGrabEngine::new(GrabPlatform::Macos);
        let cmd = mods_cmd();
        let none = NativeModifierSnapshot::default();

        // Press Cmd+Tab while active
        let d1 = engine.handle_key_event(key_in(true, true, 100, "Tab", true, cmd));
        assert_eq!(
            d1,
            GrabDecision::SwallowAndEmit(vec![NativeKeyPayload::Kd {
                code: "Tab".to_string(),
                repeat: false,
                mods: cmd,
            }])
        );

        // User releases Cmd FIRST (before releasing Tab) -> passes through + emits idempotent MetaLeft ku sync
        let d2 = engine.handle_key_event(key_in(true, true, 140, "MetaLeft", false, none));
        assert_eq!(
            d2,
            GrabDecision::PassThrough {
                sync_events: vec![NativeKeyPayload::Ku {
                    code: "MetaLeft".to_string(),
                    mods: none,
                }]
            }
        );

        // Now grab turns off (e.g. focus loss race) BEFORE Tab key-up arrives -> Tab ku is STILL swallowed & emitted!
        let d3 = engine.handle_key_event(key_in(false, false, 160, "Tab", false, none));
        assert_eq!(
            d3,
            GrabDecision::SwallowAndEmit(vec![NativeKeyPayload::Ku {
                code: "Tab".to_string(),
                mods: none,
            }])
        );
        assert!(!engine.has_swallowed_keys());

        // Reset on blur/timeout reports true when swallowed keys were active, then false
        engine.handle_key_event(key_in(true, true, 200, "Space", true, cmd));
        assert!(engine.has_swallowed_keys());
        assert!(engine.reset());
        assert!(!engine.has_swallowed_keys());
        assert!(!engine.reset());
    }

    #[test]
    fn double_tap_right_option_and_right_ctrl_toggle_escape_and_cancel_on_intervening_keys() {
        // macOS Right Option double-tap within 400ms
        let mut mac = ShortcutGrabEngine::new(GrabPlatform::Macos);
        let alt_r = NativeModifierSnapshot {
            alt: true,
            alt_right: true,
            ..Default::default()
        };
        let none = NativeModifierSnapshot::default();

        assert_eq!(
            mac.handle_key_event(key_in(true, true, 100, "AltRight", true, alt_r)),
            GrabDecision::PassThrough { sync_events: vec![] }
        );
        assert_eq!(
            mac.handle_key_event(key_in(true, true, 180, "AltRight", false, none)),
            GrabDecision::PassThrough { sync_events: vec![] }
        );
        assert_eq!(
            mac.handle_key_event(key_in(true, true, 300, "AltRight", true, alt_r)),
            GrabDecision::PassThrough { sync_events: vec![] }
        );
        assert_eq!(
            mac.handle_key_event(key_in(true, true, 360, "AltRight", false, none)),
            GrabDecision::ToggleEscapeAndReset
        );

        // Intervening key between taps cancels double-tap!
        mac.handle_key_event(key_in(true, true, 1000, "AltRight", true, alt_r));
        mac.handle_key_event(key_in(true, true, 1060, "AltRight", false, none));
        mac.handle_key_event(key_in(true, true, 1120, "KeyA", true, none));
        mac.handle_key_event(key_in(true, true, 1180, "AltRight", true, alt_r));
        assert_eq!(
            mac.handle_key_event(key_in(true, true, 1240, "AltRight", false, none)),
            GrabDecision::PassThrough { sync_events: vec![] }
        );

        // Taps separated by > DOUBLE_TAP_WINDOW_MS do not trigger
        mac.handle_key_event(key_in(true, true, 2000, "AltRight", true, alt_r));
        mac.handle_key_event(key_in(true, true, 2050, "AltRight", false, none));
        mac.handle_key_event(key_in(true, true, 2500, "AltRight", true, alt_r));
        assert_eq!(
            mac.handle_key_event(key_in(true, true, 2550, "AltRight", false, none)),
            GrabDecision::PassThrough { sync_events: vec![] }
        );

        // Windows Right Ctrl double-tap works even when paused (escape_listen=true, active_grab=false)
        let mut win = ShortcutGrabEngine::new(GrabPlatform::Windows);
        let ctrl_r = NativeModifierSnapshot {
            ctrl: true,
            ctrl_right: true,
            ..Default::default()
        };
        win.handle_key_event(key_in(true, false, 100, "ControlRight", true, ctrl_r));
        win.handle_key_event(key_in(true, false, 160, "ControlRight", false, none));
        win.handle_key_event(key_in(true, false, 280, "ControlRight", true, ctrl_r));
        assert_eq!(
            win.handle_key_event(key_in(true, false, 340, "ControlRight", false, none)),
            GrabDecision::ToggleEscapeAndReset
        );
    }
}
