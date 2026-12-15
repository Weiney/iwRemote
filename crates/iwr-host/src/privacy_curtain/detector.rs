pub const TRIPLE_ESC_WINDOW_MS: u64 = 900;
pub const TRIPLE_ESC_REQUIRED_EDGES: usize = 3;
pub const QUAD_CLICK_WINDOW_MS: u64 = 1_200;
pub const QUAD_CLICK_REQUIRED: usize = 4;
#[cfg(any(target_os = "macos", windows))]
pub(crate) const CURTAIN_HUD_HINT_TEXT: &str =
    "远程控制隐私防窥中 · 连按 3 次 Esc / Ctrl+Alt+Esc 或连点 4 次鼠标恢复本机显示";
#[cfg(any(target_os = "macos", windows))]
pub(crate) const CURTAIN_HUD_DURATION_MS: u64 = 3_000;

#[derive(Debug, Default)]
pub struct TripleEscDetector {
    was_down: bool,
    rising_edges_ms: Vec<u64>,
}

impl TripleEscDetector {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn poll(&mut self, now_ms: u64, is_down: bool) -> bool {
        self.poll_with_modifiers(now_ms, is_down, false, false)
    }

    pub fn poll_with_modifiers(
        &mut self,
        now_ms: u64,
        esc_down: bool,
        ctrl_down: bool,
        alt_down: bool,
    ) -> bool {
        let rising = !self.was_down && esc_down;
        self.was_down = esc_down;
        if !rising {
            return false;
        }
        if ctrl_down && alt_down {
            self.rising_edges_ms.clear();
            return true;
        }
        self.rising_edges_ms
            .retain(|&ts| now_ms.saturating_sub(ts) <= TRIPLE_ESC_WINDOW_MS);
        self.rising_edges_ms.push(now_ms);
        if self.rising_edges_ms.len() >= TRIPLE_ESC_REQUIRED_EDGES {
            self.rising_edges_ms.clear();
            return true;
        }
        false
    }
}

#[derive(Debug, Default)]
pub struct QuadClickDetector {
    clicks_ms: Vec<u64>,
}

impl QuadClickDetector {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn poll(&mut self, now_ms: u64) -> bool {
        self.clicks_ms
            .retain(|&ts| now_ms.saturating_sub(ts) <= QUAD_CLICK_WINDOW_MS);
        self.clicks_ms.push(now_ms);
        if self.clicks_ms.len() >= QUAD_CLICK_REQUIRED {
            self.clicks_ms.clear();
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn triple_esc_detector_triggers_on_three_rising_edges_within_900ms() {
        let mut det = TripleEscDetector::new();
        assert!(!det.poll(100, true));
        assert!(!det.poll(150, true));
        assert!(!det.poll(200, false));
        assert!(!det.poll(400, true));
        assert!(!det.poll(450, false));
        assert!(det.poll(950, true));

        let mut slow = TripleEscDetector::new();
        assert!(!slow.poll(0, true));
        assert!(!slow.poll(50, false));
        assert!(!slow.poll(500, true));
        assert!(!slow.poll(550, false));
        assert!(!slow.poll(1000, true));

        let mut chord = TripleEscDetector::new();
        assert!(!chord.poll_with_modifiers(10, true, true, false));
        assert!(!chord.poll_with_modifiers(20, false, true, true));
        assert!(chord.poll_with_modifiers(30, true, true, true));
    }

    #[test]
    fn quad_click_detector_triggers_within_window_and_resets() {
        let mut det = QuadClickDetector::new();
        assert!(!det.poll(100));
        assert!(!det.poll(400));
        assert!(!det.poll(800));
        assert!(det.poll(1250));

        // Resets after firing so 5th click does not double-fire.
        assert!(!det.poll(1300));
        assert!(!det.poll(1400));
        assert!(!det.poll(1500));
        assert!(det.poll(1600));

        // 4 clicks spread over 1500ms do not trigger.
        let mut slow = QuadClickDetector::new();
        assert!(!slow.poll(0));
        assert!(!slow.poll(500));
        assert!(!slow.poll(1000));
        assert!(!slow.poll(1500));
    }
}
