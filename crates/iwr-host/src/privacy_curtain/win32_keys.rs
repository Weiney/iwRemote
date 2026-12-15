use std::time::Instant;

use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    VK_CONTROL, VK_ESCAPE, VK_LCONTROL, VK_LMENU, VK_MENU, VK_RCONTROL, VK_RMENU,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{RI_KEY_BREAK, RI_KEY_E0};

use super::detector::TripleEscDetector;

pub(super) struct PhysicalKeyState {
    origin: Instant,
    detector: TripleEscDetector,
    ctrl_mask: u8,
    alt_mask: u8,
}

impl PhysicalKeyState {
    pub(super) fn new() -> Self {
        Self {
            origin: Instant::now(),
            detector: TripleEscDetector::new(),
            ctrl_mask: 0,
            alt_mask: 0,
        }
    }

    pub(super) fn reset(&mut self) {
        self.origin = Instant::now();
        self.detector = TripleEscDetector::new();
        self.ctrl_mask = 0;
        self.alt_mask = 0;
    }

    pub(super) fn handle_raw_keyboard(&mut self, vkey: u16, flags: u16) -> bool {
        let is_down = (flags & (RI_KEY_BREAK as u16)) == 0;
        let bit: u8 = if (flags & (RI_KEY_E0 as u16)) != 0 {
            2
        } else {
            1
        };
        self.handle_key_event(vkey, is_down, bit)
    }

    pub(super) fn handle_key_event(&mut self, vkey: u16, is_down: bool, side_bit: u8) -> bool {
        if vkey == VK_CONTROL || vkey == VK_LCONTROL || vkey == VK_RCONTROL {
            let mask = if vkey == VK_RCONTROL {
                2
            } else if vkey == VK_LCONTROL {
                1
            } else {
                side_bit
            };
            if is_down {
                self.ctrl_mask |= mask;
            } else {
                self.ctrl_mask &= !mask;
            }
            return false;
        }
        if vkey == VK_MENU || vkey == VK_LMENU || vkey == VK_RMENU {
            let mask = if vkey == VK_RMENU {
                2
            } else if vkey == VK_LMENU {
                1
            } else {
                side_bit
            };
            if is_down {
                self.alt_mask |= mask;
            } else {
                self.alt_mask &= !mask;
            }
            return false;
        }
        if vkey == VK_ESCAPE {
            let now_ms = self.origin.elapsed().as_millis() as u64;
            return self.detector.poll_with_modifiers(
                now_ms,
                is_down,
                self.ctrl_mask != 0,
                self.alt_mask != 0,
            );
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::PhysicalKeyState;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{VK_CONTROL, VK_ESCAPE, VK_MENU};
    use windows_sys::Win32::UI::WindowsAndMessaging::RI_KEY_BREAK;

    #[test]
    fn win32_raw_keyboard_state_detects_triple_esc_and_ctrl_alt_esc_without_repeat_false_positives()
    {
        let mut ks = PhysicalKeyState::new();
        assert!(!ks.handle_raw_keyboard(VK_ESCAPE, 0));
        assert!(!ks.handle_raw_keyboard(VK_ESCAPE, 0));
        assert!(!ks.handle_raw_keyboard(VK_ESCAPE, 0));
        assert!(!ks.handle_raw_keyboard(VK_ESCAPE, RI_KEY_BREAK as u16));
        assert!(!ks.handle_raw_keyboard(VK_ESCAPE, 0));
        assert!(!ks.handle_raw_keyboard(VK_ESCAPE, RI_KEY_BREAK as u16));
        assert!(ks.handle_raw_keyboard(VK_ESCAPE, 0));

        let mut chord = PhysicalKeyState::new();
        assert!(!chord.handle_raw_keyboard(VK_CONTROL, 0));
        assert!(!chord.handle_raw_keyboard(VK_MENU, 0));
        assert!(chord.handle_raw_keyboard(VK_ESCAPE, 0));
    }
}
