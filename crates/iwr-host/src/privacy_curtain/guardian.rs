pub(crate) const CURTAIN_GUARDIAN_TITLE: &str = "iwRemote · 隐私防窥保护中";
pub(crate) const GUARDIAN_DRIFT_STEP_SECS: u64 = 15;

const ORBIT_OFFSETS: [(f64, f64); 16] = [
    (0.0, -12.0),
    (5.0, -11.0),
    (9.0, -8.0),
    (12.0, -4.0),
    (14.0, 0.0),
    (12.0, 4.0),
    (9.0, 8.0),
    (5.0, 11.0),
    (0.0, 12.0),
    (-5.0, 11.0),
    (-9.0, 8.0),
    (-12.0, 4.0),
    (-14.0, 0.0),
    (-12.0, -4.0),
    (-9.0, -8.0),
    (-5.0, -11.0),
];

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct GuardianRect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl GuardianRect {
    const fn new(x: f64, y: f64, w: f64, h: f64) -> Self {
        Self { x, y, w, h }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct GuardianLayout {
    pub orb: GuardianRect,
    pub stem: GuardianRect,
    pub head: GuardianRect,
    pub head_radius: f64,
    pub left_visor: GuardianRect,
    pub right_visor: GuardianRect,
    pub visor_radius: f64,
    pub caption: GuardianRect,
}

pub(crate) fn orbit_offset(step: u64) -> (f64, f64) {
    let idx = usize::try_from(step % 16).unwrap_or(0);
    ORBIT_OFFSETS.get(idx).copied().unwrap_or((0.0, 0.0))
}

pub(crate) fn compute_guardian_layout(screen_w: f64, screen_h: f64, step: u64) -> GuardianLayout {
    const ORB_SIZE: f64 = 10.0;
    const STEM_W: f64 = 3.5;
    const STEM_H: f64 = 9.0;
    const HEAD_W: f64 = 60.0;
    const HEAD_H: f64 = 44.0;
    const HEAD_RADIUS: f64 = 20.0;
    const VISOR_W: f64 = 13.0;
    const VISOR_H: f64 = 4.0;
    const VISOR_RADIUS: f64 = 2.0;
    const VISOR_GAP: f64 = 8.0;
    const CAPTION_GAP: f64 = 16.0;
    const CAPTION_H: f64 = 22.0;
    const TOTAL_H: f64 = ORB_SIZE + STEM_H + HEAD_H + CAPTION_GAP + CAPTION_H;
    const HUD_RESERVED_BOTTOM: f64 = 114.0;

    let sw = if screen_w.is_finite() { screen_w.max(0.0) } else { 0.0 };
    let sh = if screen_h.is_finite() { screen_h.max(0.0) } else { 0.0 };
    let (dx, dy) = orbit_offset(step);

    let half_head = HEAD_W * 0.5;
    let cx_min = (half_head + 8.0).min(sw * 0.5);
    let cx_max = (sw - cx_min).max(cx_min);
    let cx = (sw * 0.5 + dx).clamp(cx_min, cx_max);

    let min_y = 8.0_f64.min((sh - TOTAL_H).max(0.0));
    let bottom_margin = if sh >= 360.0 { HUD_RESERVED_BOTTOM } else { 8.0 };
    let max_y = (sh - bottom_margin - TOTAL_H).max(min_y);
    let top_y = (sh * 0.5 - 58.0 + dy).clamp(min_y, max_y);

    let head_y = top_y + ORB_SIZE + STEM_H;
    let visor_y = head_y + (HEAD_H - VISOR_H) * 0.5;
    let caption_w = (sw - 24.0).clamp(0.0, 260.0);
    let caption_x_max = (sw - 12.0 - caption_w).max(0.0);
    let caption_x = (cx - caption_w * 0.5).clamp(12.0_f64.min(caption_x_max), caption_x_max);

    GuardianLayout {
        orb: GuardianRect::new(cx - ORB_SIZE * 0.5, top_y, ORB_SIZE, ORB_SIZE),
        stem: GuardianRect::new(cx - STEM_W * 0.5, top_y + ORB_SIZE, STEM_W, STEM_H),
        head: GuardianRect::new(cx - half_head, head_y, HEAD_W, HEAD_H),
        head_radius: HEAD_RADIUS,
        left_visor: GuardianRect::new(cx - VISOR_GAP * 0.5 - VISOR_W, visor_y, VISOR_W, VISOR_H),
        right_visor: GuardianRect::new(cx + VISOR_GAP * 0.5, visor_y, VISOR_W, VISOR_H),
        visor_radius: VISOR_RADIUS,
        caption: GuardianRect::new(caption_x, head_y + HEAD_H + CAPTION_GAP, caption_w, CAPTION_H),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_inside_bounds(rect: GuardianRect, w: f64, h: f64, label: &str) {
        assert!(rect.x >= 0.0 && rect.y >= 0.0, "{label} negative origin: {rect:?}");
        assert!(rect.x + rect.w <= w, "{label} exceeds width {w}: {rect:?}");
        assert!(rect.y + rect.h <= h, "{label} exceeds height {h}: {rect:?}");
    }

    #[test]
    fn orbit_steps_are_distinct_bounded_within_14px_and_wrap_at_period_16() {
        let mut seen = Vec::with_capacity(16);
        for step in 0..16u64 {
            let (dx, dy) = orbit_offset(step);
            assert!(dx.abs() <= 14.0 && dy.abs() <= 14.0, "step {step} out of bounds: ({dx}, {dy})");
            assert!(!seen.contains(&(dx.to_bits(), dy.to_bits())), "duplicate orbit offset at step {step}");
            seen.push((dx.to_bits(), dy.to_bits()));
            assert_eq!(orbit_offset(step + 16), (dx, dy));
        }
    }

    #[test]
    fn guardian_layout_stays_within_screen_and_avoids_bottom_hud_pill() {
        for (w, h) in [(2560.0, 1440.0), (1512.0, 982.0), (640.0, 360.0), (320.0, 240.0)] {
            let hud_pill_top = h - 72.0 - 34.0;
            for step in 0..16u64 {
                let l = compute_guardian_layout(w, h, step);
                for (name, r) in [
                    ("orb", l.orb),
                    ("stem", l.stem),
                    ("head", l.head),
                    ("left_visor", l.left_visor),
                    ("right_visor", l.right_visor),
                    ("caption", l.caption),
                ] {
                    assert_inside_bounds(r, w, h, name);
                }
                assert!(l.orb.y + l.orb.h <= l.head.y);
                assert!(l.caption.y >= l.head.y + l.head.h);
                if h >= 360.0 {
                    assert!(
                        l.caption.y + l.caption.h < hud_pill_top,
                        "caption overlaps HUD pill on {w}x{h} at step {step}"
                    );
                }
            }
        }
    }
}
