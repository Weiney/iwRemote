use iwr_protocol::{QualityPreset, QualitySettings};

fn custom_bitrate_to_jpeg_quality(bitrate_kbps: Option<u32>) -> u8 {
    let kbps = u64::from(bitrate_kbps.unwrap_or(8_000).clamp(1_000, 100_000));
    let scaled = if kbps <= 8_000 {
        50 + ((kbps - 1_000) * 30 + 3_500) / 7_000
    } else if kbps <= 20_000 {
        80 + ((kbps - 8_000) * 8 + 6_000) / 12_000
    } else if kbps <= 50_000 {
        88 + ((kbps - 20_000) * 4 + 15_000) / 30_000
    } else {
        92 + ((kbps - 50_000) * 3 + 25_000) / 50_000
    };
    u8::try_from(scaled.clamp(50, 95)).unwrap_or(95)
}

/// Returns the JPEG quality (`1..=100`) for full-frame encoding.
pub fn jpeg_quality_for_settings(settings: &QualitySettings) -> u8 {
    match settings.preset {
        QualityPreset::Smooth => 45,
        QualityPreset::Balanced => 70,
        QualityPreset::Hd => 88,
        QualityPreset::Custom => custom_bitrate_to_jpeg_quality(settings.bitrate_kbps),
    }
}

/// Returns the JPEG quality (`1..=100`) for tiled/streaming encoding.
pub fn streaming_jpeg_quality(settings: &QualitySettings) -> u8 {
    match settings.preset {
        QualityPreset::Smooth => 58,
        QualityPreset::Balanced => 80,
        QualityPreset::Hd => 92,
        QualityPreset::Custom => custom_bitrate_to_jpeg_quality(settings.bitrate_kbps),
    }
}

/// Returns the target capture and encode frame rate for the given quality settings.
pub fn target_fps_for_settings(settings: &QualitySettings) -> u32 {
    match settings.preset {
        QualityPreset::Smooth => 30,
        QualityPreset::Balanced => 60,
        QualityPreset::Hd => 60,
        QualityPreset::Custom => settings.fps.unwrap_or(60).clamp(15, 144),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iwr_protocol::CodecPreference;

    fn mk(preset: QualityPreset, bitrate_kbps: Option<u32>, fps: Option<u32>) -> QualitySettings {
        QualitySettings {
            preset,
            bitrate_kbps,
            fps,
            codec: CodecPreference::Jpeg,
        }
    }

    #[test]
    fn custom_bitrate_curve_matches_endpoints_symmetry_and_monotonicity() {
        assert_eq!(
            jpeg_quality_for_settings(&mk(QualityPreset::Smooth, None, None)),
            45
        );
        assert_eq!(
            jpeg_quality_for_settings(&mk(QualityPreset::Balanced, None, None)),
            70
        );
        assert_eq!(
            jpeg_quality_for_settings(&mk(QualityPreset::Hd, None, None)),
            88
        );
        assert_eq!(
            streaming_jpeg_quality(&mk(QualityPreset::Smooth, None, None)),
            58
        );
        assert_eq!(
            streaming_jpeg_quality(&mk(QualityPreset::Balanced, None, None)),
            80
        );
        assert_eq!(
            streaming_jpeg_quality(&mk(QualityPreset::Hd, None, None)),
            92
        );

        // Default custom bitrate (8_000 kbps)
        assert_eq!(
            jpeg_quality_for_settings(&mk(QualityPreset::Custom, None, None)),
            80
        );
        assert_eq!(
            streaming_jpeg_quality(&mk(QualityPreset::Custom, None, None)),
            80
        );

        let expected_points = [
            (500, 50),
            (1_000, 50),
            (8_000, 80),
            (20_000, 88),
            (50_000, 92),
            (100_000, 95),
            (250_000, 95),
        ];
        for (kbps, expected) in expected_points {
            let s = mk(QualityPreset::Custom, Some(kbps), None);
            assert_eq!(
                jpeg_quality_for_settings(&s),
                expected,
                "full mismatch at {kbps} kbps"
            );
            assert_eq!(
                streaming_jpeg_quality(&s),
                expected,
                "stream mismatch at {kbps} kbps"
            );
        }

        let mut prev = 0u8;
        for kbps in (1_000..=100_000).step_by(500) {
            let q = jpeg_quality_for_settings(&mk(QualityPreset::Custom, Some(kbps), None));
            assert!(q >= prev, "non-monotonic at {kbps} kbps: {q} < {prev}");
            prev = q;
        }
    }

    #[test]
    fn target_fps_clamps_custom_up_to_144_and_keeps_presets_unchanged() {
        assert_eq!(
            target_fps_for_settings(&mk(QualityPreset::Smooth, None, Some(144))),
            30
        );
        assert_eq!(
            target_fps_for_settings(&mk(QualityPreset::Balanced, None, Some(144))),
            60
        );
        assert_eq!(
            target_fps_for_settings(&mk(QualityPreset::Hd, None, Some(144))),
            60
        );

        assert_eq!(
            target_fps_for_settings(&mk(QualityPreset::Custom, None, None)),
            60
        );
        assert_eq!(
            target_fps_for_settings(&mk(QualityPreset::Custom, None, Some(5))),
            15
        );
        assert_eq!(
            target_fps_for_settings(&mk(QualityPreset::Custom, None, Some(15))),
            15
        );
        assert_eq!(
            target_fps_for_settings(&mk(QualityPreset::Custom, None, Some(120))),
            120
        );
        assert_eq!(
            target_fps_for_settings(&mk(QualityPreset::Custom, None, Some(144))),
            144
        );
        assert_eq!(
            target_fps_for_settings(&mk(QualityPreset::Custom, None, Some(240))),
            144
        );
    }
}
