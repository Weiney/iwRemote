use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;

#[test]
fn baseline_capture_idempotency_and_reset_cycle() {
    let mgr = WindowRestoreManager::new(false);
    let calls = AtomicUsize::new(0);

    // 0 -> 1 captures once
    assert!(mgr.capture_if_empty_with(|| {
        calls.fetch_add(1, Ordering::SeqCst);
        WindowBaseline::default()
    }));
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    // 1 -> 2 preserves original baseline without re-capturing
    assert!(!mgr.capture_if_empty_with(|| {
        calls.fetch_add(1, Ordering::SeqCst);
        WindowBaseline::default()
    }));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(mgr.baseline.lock().unwrap().is_some());

    // restore_and_clear resets slot for next session
    let restored = AtomicUsize::new(0);
    mgr.restore_and_clear_with(|_| {
        restored.fetch_add(1, Ordering::SeqCst);
    });
    assert_eq!(restored.load(Ordering::SeqCst), 1);
    assert!(mgr.baseline.lock().unwrap().is_none());

    // Next session 0 -> 1 captures fresh baseline
    assert!(mgr.capture_if_empty_with(|| {
        calls.fetch_add(1, Ordering::SeqCst);
        WindowBaseline::default()
    }));
    assert_eq!(calls.load(Ordering::SeqCst), 2);

    // Fake mode WindowRestoreManager never mutates real OS windows.
    let fake_mgr = WindowRestoreManager::new(true);
    fake_mgr.capture_if_empty(&[]);
    assert!(fake_mgr.baseline.lock().unwrap().is_none());
    fake_mgr.restore_and_clear(&[]);
}

#[test]
fn clamp_rect_into_area_and_physical_display_rects_handle_offscreen_windows() {
    let primary = WindowRect {
        x: 0,
        y: 0,
        width: 1920,
        height: 1080,
    };
    // Untouched rect inside primary remains unchanged.
    let inside = WindowRect {
        x: 120,
        y: 80,
        width: 900,
        height: 600,
    };
    assert_eq!(clamp_rect_into_area(inside, primary, Some(28)), inside);

    // Off-screen virtual display window (x = 2200) is evacuated onto primary and respects menu bar y >= 28.
    let stranded = WindowRect {
        x: 2200,
        y: 0,
        width: 1000,
        height: 700,
    };
    assert_eq!(
        clamp_rect_into_area(stranded, primary, Some(28)),
        WindowRect {
            x: 920,
            y: 28,
            width: 1000,
            height: 700,
        }
    );

    // Oversized window from a larger virtual display is shrunk to fit primary work area.
    let oversized = WindowRect {
        x: -500,
        y: -100,
        width: 3000,
        height: 2000,
    };
    assert_eq!(
        clamp_rect_into_area(oversized, primary, Some(28)),
        WindowRect {
            x: 0,
            y: 28,
            width: 1920,
            height: 1052,
        }
    );

    let displays = vec![
        DisplayInfo {
            id: "cg-1".to_string(),
            name: "Built-in".to_string(),
            x: 0,
            y: 0,
            width: 3024,
            height: 1964,
            scale_factor: 2.0,
            primary: true,
            is_virtual: Some(false),
            preset: None,
        },
        DisplayInfo {
            id: "cg-42".to_string(),
            name: "Snug".to_string(),
            x: 1512,
            y: 0,
            width: 1179,
            height: 2556,
            scale_factor: 3.0,
            primary: false,
            is_virtual: Some(true),
            preset: None,
        },
    ];
    let (phys, prim) = physical_display_rects(&displays);
    assert_eq!(phys.len(), 1);
    assert!(prim.is_some());
}

#[test]
fn displays_preferring_physical_promotes_target_physical_and_ignores_virtual() {
    let displays = vec![
        DisplayInfo {
            id: "phys-1".to_string(),
            name: "Main Monitor".to_string(),
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
            scale_factor: 1.0,
            primary: true,
            is_virtual: Some(false),
            preset: None,
        },
        DisplayInfo {
            id: "phys-2".to_string(),
            name: "Side Monitor".to_string(),
            x: 1920,
            y: 0,
            width: 2560,
            height: 1440,
            scale_factor: 1.0,
            primary: false,
            is_virtual: Some(false),
            preset: None,
        },
        DisplayInfo {
            id: "cg-99".to_string(),
            name: "Snug Phone".to_string(),
            x: 4480,
            y: 0,
            width: 393,
            height: 852,
            scale_factor: 2.0,
            primary: false,
            is_virtual: Some(true),
            preset: None,
        },
    ];

    // None keeps original displays intact.
    assert_eq!(displays_preferring_physical(&displays, None), displays);

    // Selecting secondary physical display promotes it to index 0 and primary=true.
    let preferred = displays_preferring_physical(&displays, Some("phys-2"));
    assert_eq!(preferred[0].id, "phys-2");
    assert!(preferred[0].primary);
    assert!(!preferred[1].primary);
    let (rects, target_primary) = physical_display_rects(&preferred);
    assert_eq!(rects.len(), 2);
    assert_eq!(
        target_primary,
        Some(WindowRect {
            x: 1920,
            y: 0,
            width: 2560,
            height: 1440,
        })
    );

    // Virtual / Snug IDs or unknown IDs are ignored (original primary preserved).
    let snug_pref = displays_preferring_physical(&displays, Some("cg-99"));
    assert_eq!(snug_pref, displays);
    let unknown_pref = displays_preferring_physical(&displays, Some("missing"));
    assert_eq!(unknown_pref, displays);
}

#[test]
fn normalize_evacuated_window_rect_expands_squeezed_and_preserves_normal_windows() {
    let desktop = WindowRect {
        x: 0,
        y: 0,
        width: 2560,
        height: 1440,
    };
    let virtual_rects = vec![WindowRect {
        x: 2560,
        y: 0,
        width: 393,
        height: 852,
    }];

    // Phone-portrait squeezed 393x820 window expands to comfortable desktop size & centers.
    let squeezed = WindowRect {
        x: 2560,
        y: 28,
        width: 393,
        height: 820,
    };
    let expanded = normalize_evacuated_window_rect(squeezed, &virtual_rects, desktop, Some(28));
    assert_eq!(
        expanded,
        WindowRect {
            x: 560,
            y: 254,
            width: 1440,
            height: 960,
        }
    );

    // Window filling >=82% of a narrow virtual display (<60% of physical width) also expands.
    let tablet_virtual = vec![WindowRect {
        x: 2560,
        y: 0,
        width: 1024,
        height: 768,
    }];
    let narrow_filled = WindowRect {
        x: 2560,
        y: 0,
        width: 960,
        height: 740,
    };
    assert_eq!(
        normalize_evacuated_window_rect(narrow_filled, &tablet_virtual, desktop, Some(28)),
        expanded
    );

    // Normal 800x600 window born on virtual display preserves 800x600 and centers inside usable area.
    let normal_born = WindowRect {
        x: 2640,
        y: 80,
        width: 800,
        height: 600,
    };
    assert_eq!(
        normalize_evacuated_window_rect(normal_born, &tablet_virtual, desktop, Some(28)),
        WindowRect {
            x: 880,
            y: 434,
            width: 800,
            height: 600,
        }
    );

    // Window already intersecting desktop area uses clamp_rect_into_area without re-centering.
    let partial = WindowRect {
        x: 2000,
        y: 100,
        width: 800,
        height: 600,
    };
    assert_eq!(
        normalize_evacuated_window_rect(partial, &tablet_virtual, desktop, Some(28)),
        WindowRect {
            x: 1760,
            y: 100,
            width: 800,
            height: 600,
        }
    );
}

#[test]
fn virtual_display_rects_collects_virtual_and_snug_displays() {
    let displays = vec![
        DisplayInfo {
            id: "phys-1".to_string(),
            name: "Main Monitor".to_string(),
            x: 0,
            y: 0,
            width: 2560,
            height: 1440,
            scale_factor: 1.0,
            primary: true,
            is_virtual: Some(false),
            preset: None,
        },
        DisplayInfo {
            id: "cg-42".to_string(),
            name: "Snug".to_string(),
            x: 2560,
            y: 0,
            width: 1179,
            height: 2556,
            scale_factor: 3.0,
            primary: false,
            is_virtual: None,
            preset: None,
        },
    ];
    let vrects = virtual_display_rects(&displays);
    assert_eq!(vrects.len(), 1);
    assert_eq!(vrects[0].x, 2560);
    if cfg!(target_os = "macos") {
        assert_eq!(vrects[0].width, 393);
        assert_eq!(vrects[0].height, 852);
    } else {
        assert_eq!(vrects[0].width, 1179);
        assert_eq!(vrects[0].height, 2556);
    }
}

#[test]
fn observe_physical_windows_preserves_original_desktop_size_without_overwriting() {
    let mgr = WindowRestoreManager::new(false);

    #[cfg(target_os = "macos")]
    {
        mgr.observe_physical_windows_with(|| WindowBaseline {
            entries: vec![macos::SavedMacWindow {
                window_id: Some(101),
                pid: 4242,
                title: "Editor".to_string(),
                x: 100.0,
                y: 80.0,
                width: 1600.0,
                height: 1000.0,
                minimized: false,
            }],
        });

        // Second observation after window 101 was shrunk to phone size + new window 202 appeared:
        // original 1600x1000 baseline for 101 MUST remain immutable, while 202 is appended.
        mgr.observe_physical_windows_with(|| WindowBaseline {
            entries: vec![
                macos::SavedMacWindow {
                    window_id: Some(101),
                    pid: 4242,
                    title: "Editor".to_string(),
                    x: 2560.0,
                    y: 28.0,
                    width: 393.0,
                    height: 820.0,
                    minimized: false,
                },
                macos::SavedMacWindow {
                    window_id: Some(202),
                    pid: 4242,
                    title: "Inspector".to_string(),
                    x: 200.0,
                    y: 120.0,
                    width: 900.0,
                    height: 700.0,
                    minimized: false,
                },
            ],
        });

        let guard = mgr.baseline.lock().unwrap();
        let entries = &guard.as_ref().unwrap().entries;
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].window_id, Some(101));
        assert_eq!(entries[0].width, 1600.0);
        assert_eq!(entries[0].height, 1000.0);
        assert_eq!(entries[1].window_id, Some(202));
        assert_eq!(entries[1].width, 900.0);
    }

    #[cfg(windows)]
    {
        mgr.observe_physical_windows_with(|| WindowBaseline {
            entries: vec![win32::SavedWin32Window {
                hwnd: 101,
                flags: 0,
                show_cmd: 1,
                pt_min: (0, 0),
                pt_max: (0, 0),
                rc_normal: WindowRect {
                    x: 100,
                    y: 80,
                    width: 1600,
                    height: 1000,
                },
                rect: WindowRect {
                    x: 100,
                    y: 80,
                    width: 1600,
                    height: 1000,
                },
            }],
        });

        mgr.observe_physical_windows_with(|| WindowBaseline {
            entries: vec![
                win32::SavedWin32Window {
                    hwnd: 101,
                    flags: 0,
                    show_cmd: 1,
                    pt_min: (0, 0),
                    pt_max: (0, 0),
                    rc_normal: WindowRect {
                        x: 2560,
                        y: 0,
                        width: 393,
                        height: 852,
                    },
                    rect: WindowRect {
                        x: 2560,
                        y: 0,
                        width: 393,
                        height: 852,
                    },
                },
                win32::SavedWin32Window {
                    hwnd: 202,
                    flags: 0,
                    show_cmd: 1,
                    pt_min: (0, 0),
                    pt_max: (0, 0),
                    rc_normal: WindowRect {
                        x: 200,
                        y: 120,
                        width: 900,
                        height: 700,
                    },
                    rect: WindowRect {
                        x: 200,
                        y: 120,
                        width: 900,
                        height: 700,
                    },
                },
            ],
        });

        let guard = mgr.baseline.lock().unwrap();
        let entries = &guard.as_ref().unwrap().entries;
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].hwnd, 101);
        assert_eq!(entries[0].rc_normal.width, 1600);
        assert_eq!(entries[1].hwnd, 202);
        assert_eq!(entries[1].rc_normal.width, 900);
    }

    #[cfg(not(any(target_os = "macos", windows)))]
    let _ = &mgr;
}

#[test]
fn electron_snug_660_and_tablet_snug_are_expanded_while_calculator_is_untouched() {
    let physical = WindowRect {
        x: 0,
        y: 0,
        width: 1440,
        height: 998,
    };
    let snug_phone = vec![WindowRect {
        x: -660,
        y: 30,
        width: 660,
        height: 1097,
    }];
    let snug_widths = [660];

    // 1a. ElectronApp currently sitting on Snug display (-660, 30, 660x1097)
    let electron_on_snug = WindowRect {
        x: -660,
        y: 30,
        width: 660,
        height: 1097,
    };
    assert!(is_virtual_squeezed_window_rect(
        electron_on_snug,
        &snug_phone,
        &snug_widths,
        physical,
        Some(47),
    ));
    let norm_from_snug = normalize_evacuated_window_rect_with_snug(
        electron_on_snug,
        &snug_phone,
        &snug_widths,
        physical,
        Some(47),
    );
    assert_eq!(
        norm_from_snug,
        WindowRect {
            x: 230,
            y: 161,
            width: 979,
            height: 722,
        }
    );

    // 1b. Already-relocated/poisoned ElectronApp on physical display (0, 47, 660x951)
    let electron_poisoned_on_physical = WindowRect {
        x: 0,
        y: 47,
        width: 660,
        height: 951,
    };
    assert!(is_relocated_snug_tiled_window_on_physical(
        electron_poisoned_on_physical,
        &snug_phone,
        &snug_widths,
        physical,
        Some(28),
    ));
    assert!(is_relocated_snug_tiled_window_on_physical(
        electron_poisoned_on_physical,
        &[],
        &snug_widths,
        physical,
        Some(28),
    ));
    assert!(is_relocated_snug_tiled_window_on_physical(
        electron_poisoned_on_physical,
        &[],
        &[],
        physical,
        Some(28),
    ));
    let healed = normalize_evacuated_window_rect_with_snug(
        electron_poisoned_on_physical,
        &snug_phone,
        &snug_widths,
        physical,
        Some(47),
    );
    assert_eq!(healed, norm_from_snug);

    // 1c. Small utility window like Calculator (260x380 at [100, 100]) must NEVER be flagged on physical
    let calculator = WindowRect {
        x: 100,
        y: 100,
        width: 260,
        height: 380,
    };
    assert!(!is_relocated_snug_tiled_window_on_physical(
        calculator,
        &snug_phone,
        &snug_widths,
        physical,
        Some(28),
    ));

    // 2. Tablet/iPad Snug virtual display (976x673 on 1440x900)
    let laptop_phys = WindowRect {
        x: 0,
        y: 0,
        width: 1440,
        height: 900,
    };
    let ipad_snug = vec![WindowRect {
        x: -976,
        y: 0,
        width: 976,
        height: 673,
    }];
    let app_on_ipad = WindowRect {
        x: -976,
        y: 25,
        width: 976,
        height: 648,
    };
    assert!(is_virtual_squeezed_window_rect(
        app_on_ipad,
        &ipad_snug,
        &[],
        laptop_phys,
        Some(28),
    ));
    let expanded_ipad = normalize_evacuated_window_rect_with_snug(
        app_on_ipad,
        &ipad_snug,
        &[],
        laptop_phys,
        Some(28),
    );
    assert_eq!(expanded_ipad.width, 979);
    assert_eq!(expanded_ipad.height, 662);
}

#[test]
fn evacuate_and_restore_preserving_baseline_retains_baseline_across_repeated_switches() {
    let mgr = WindowRestoreManager::new(false);

    #[cfg(target_os = "macos")]
    {
        mgr.observe_physical_windows_with(|| WindowBaseline {
            entries: vec![macos::SavedMacWindow {
                window_id: Some(777),
                pid: 999999,
                title: "ElectronApp".to_string(),
                x: 120.0,
                y: 80.0,
                width: 1180.0,
                height: 820.0,
                minimized: false,
            }],
        });

        let displays = vec![
            DisplayInfo {
                id: "cg-1".to_string(),
                name: "Built-in".to_string(),
                x: 0,
                y: 0,
                width: 1440,
                height: 998,
                scale_factor: 1.0,
                primary: true,
                is_virtual: Some(false),
                preset: None,
            },
            DisplayInfo {
                id: "cg-42".to_string(),
                name: "Snug".to_string(),
                x: -660,
                y: 30,
                width: 660,
                height: 1097,
                scale_factor: 1.0,
                primary: false,
                is_virtual: Some(true),
                preset: None,
            },
        ];

        // Virtual -> Physical (1st)
        mgr.evacuate_and_restore_preserving_baseline(&displays, Some("cg-1"));
        assert!(mgr.baseline.lock().unwrap().is_some());

        // Switching back Physical -> Virtual observes shrunk ElectronApp (660x951); original baseline 1180x820 must remain!
        mgr.observe_physical_windows_with(|| WindowBaseline {
            entries: vec![macos::SavedMacWindow {
                window_id: Some(777),
                pid: 999999,
                title: "ElectronApp".to_string(),
                x: 0.0,
                y: 47.0,
                width: 660.0,
                height: 951.0,
                minimized: false,
            }],
        });

        // Virtual -> Physical (2nd)
        mgr.evacuate_and_restore_preserving_baseline(&displays, Some("cg-1"));
        let guard = mgr.baseline.lock().unwrap();
        let entries = &guard.as_ref().unwrap().entries;
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].width, 1180.0);
        assert_eq!(entries[0].height, 820.0);
    }

    #[cfg(not(target_os = "macos"))]
    {
        assert!(mgr.capture_if_empty_with(WindowBaseline::default));
        mgr.evacuate_and_restore_preserving_baseline(&[], None);
        assert!(mgr.baseline.lock().unwrap().is_some());
    }
}

#[test]
fn win32_narrow_virtual_widths_heals_portrait_squeezed_windows_within_55_percent_cap() {
    let qhd = WindowRect {
        x: 0,
        y: 0,
        width: 2560,
        height: 1400,
    };
    let widths_qhd = win32_narrow_virtual_widths(&[], qhd.width);
    assert!(widths_qhd.contains(&1080));
    assert!(widths_qhd.contains(&720));

    // A 1080x1380 portrait-squeezed window relocated onto 2560x1400 heals to comfortable desktop width.
    let squeezed_1080 = WindowRect {
        x: 0,
        y: 0,
        width: 1080,
        height: 1380,
    };
    let healed =
        normalize_evacuated_window_rect_with_snug(squeezed_1080, &[], &widths_qhd, qhd, None);
    assert!(healed.width > 1080);

    // On a 1920x1080 monitor, 1080 exceeds 55% (1056) so 1080 is excluded while 720 is included.
    let fhd = WindowRect {
        x: 0,
        y: 0,
        width: 1920,
        height: 1040,
    };
    let widths_fhd = win32_narrow_virtual_widths(&[], fhd.width);
    assert!(!widths_fhd.contains(&1080));
    assert!(widths_fhd.contains(&720));
}

#[cfg(target_os = "macos")]
#[test]
fn compositor_nudge_width_nudges_valid_desktop_widths_and_skips_tiny_or_non_finite() {
    let cases = [
        (1293.0, Some(1294.0)),
        (120.0, Some(121.0)),
        (119.99, None),
        (0.0, None),
        (-660.0, None),
        (f64::NAN, None),
        (f64::INFINITY, None),
        (f64::NEG_INFINITY, None),
    ];
    for (input, expected) in cases {
        assert_eq!(
            macos_ffi::compositor_nudge_width(input),
            expected,
            "unexpected nudge width for {input:?}"
        );
    }
}

#[cfg(target_os = "macos")]
#[test]
fn calayerhost_app_bundle_detection_matches_electron_and_chromium_and_ignores_native() {
    use std::path::Path;
    use std::sync::atomic::AtomicUsize;

    static TEMP_SEQ: AtomicUsize = AtomicUsize::new(0);
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let root = std::env::temp_dir().join(format!(
        "iwr-calayerhost-test-{}-{seq}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);

    let mock_electron_exec = root.join("MockElectron.app/Contents/MacOS/MockApp");
    let mock_electron_fw =
        root.join("MockElectron.app/Contents/Frameworks/Electron Framework.framework");
    std::fs::create_dir_all(mock_electron_exec.parent().unwrap()).unwrap();
    std::fs::create_dir_all(&mock_electron_fw).unwrap();
    std::fs::write(&mock_electron_exec, b"").unwrap();
    assert!(macos_ffi::is_calayerhost_app_bundle_from_exec_path(
        &mock_electron_exec
    ));

    let mock_chrome_exec = root.join("MockChrome.app/Contents/MacOS/Google Chrome");
    let mock_chrome_fw =
        root.join("MockChrome.app/Contents/Frameworks/Google Chrome Framework.framework");
    std::fs::create_dir_all(mock_chrome_exec.parent().unwrap()).unwrap();
    std::fs::create_dir_all(&mock_chrome_fw).unwrap();
    std::fs::write(&mock_chrome_exec, b"").unwrap();
    assert!(macos_ffi::is_calayerhost_app_bundle_from_exec_path(
        &mock_chrome_exec
    ));

    let native_safari_exec = root.join("NativeSafari.app/Contents/MacOS/Safari");
    std::fs::create_dir_all(native_safari_exec.parent().unwrap()).unwrap();
    std::fs::write(&native_safari_exec, b"").unwrap();
    assert!(!macos_ffi::is_calayerhost_app_bundle_from_exec_path(
        &native_safari_exec
    ));

    assert!(!macos_ffi::is_calayerhost_app_bundle_from_exec_path(
        Path::new("/usr/bin/ssh")
    ));

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn window_baseline_crash_marker_disk_persistence_and_cleanup_round_trip() {
    use std::time::{SystemTime, UNIX_EPOCH};

    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "iwr-window-baseline-marker-test-{}-{nonce}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    let snug_path = dir.join("snug-observation.json");
    let marker_path = resolve_window_baseline_marker_path(Some(&snug_path));
    assert_eq!(marker_path, dir.join("window-baseline-restore.json"));

    let mgr = WindowRestoreManager::new_with_marker_path(false, Some(marker_path.clone()));
    assert!(!mgr.has_pending_crash_marker());

    #[cfg(target_os = "macos")]
    let sample_baseline = WindowBaseline {
        entries: vec![macos::SavedMacWindow {
            window_id: Some(777),
            pid: 4242,
            title: "Crash Rescue Window".to_string(),
            x: 120.0,
            y: 80.0,
            width: 1100.0,
            height: 760.0,
            minimized: false,
        }],
    };
    #[cfg(windows)]
    let sample_baseline = WindowBaseline {
        entries: vec![win32::SavedWin32Window {
            hwnd: 0x1234,
            flags: 0,
            show_cmd: 1,
            pt_min: (-1, -1),
            pt_max: (-1, -1),
            rc_normal: WindowRect {
                x: 120,
                y: 80,
                width: 1100,
                height: 760,
            },
            rect: WindowRect {
                x: 120,
                y: 80,
                width: 1100,
                height: 760,
            },
        }],
    };
    #[cfg(not(any(target_os = "macos", windows)))]
    let sample_baseline = WindowBaseline::default();

    // Capturing baseline persists crash-recovery marker atomically to disk.
    assert!(mgr.capture_if_empty_with(|| sample_baseline.clone()));
    assert!(
        marker_path.exists(),
        "capturing baseline must persist crash marker on disk"
    );
    let has_tmp = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .any(|e| e.file_name().to_string_lossy().ends_with(".tmp"));
    assert!(!has_tmp, "atomic marker write must leave zero .tmp files");

    // Simulate unclean crash: drop mgr without calling restore_and_clear, then construct a fresh manager.
    drop(mgr);
    assert!(marker_path.exists());

    let recovered_mgr = WindowRestoreManager::new_with_marker_path(false, Some(marker_path.clone()));
    assert!(
        recovered_mgr.has_pending_crash_marker(),
        "startup must load persisted WindowBaseline crash marker"
    );

    let mut restored_entries_count = None;
    assert!(recovered_mgr.recover_from_crash_marker_with(|loaded| {
        restored_entries_count = Some(loaded.entries.len());
    }));
    assert_eq!(restored_entries_count, Some(sample_baseline.entries.len()));
    assert!(
        !recovered_mgr.has_pending_crash_marker(),
        "crash marker state must be cleared after recovery"
    );
    assert!(
        !marker_path.exists(),
        "crash marker file must be deleted after recovery"
    );

    // Clean session teardown via restore_and_clear also deletes the marker file.
    assert!(recovered_mgr.capture_if_empty_with(|| sample_baseline.clone()));
    assert!(marker_path.exists());
    recovered_mgr.restore_and_clear_with(|_| {});
    assert!(
        !marker_path.exists(),
        "clean restore_and_clear must delete baseline marker file"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(target_os = "macos")]
#[test]
fn compositor_nudge_candidates_prefers_inward_height_then_width_and_rejects_tiny_windows() {
    // Exact Snug Phone ElectronApp geometry (660x1097): inward height-first, then inward width,
    // staying strictly inside [-660..0] without crossing x = 0 onto Physical Display 4.
    let snug_electron = macos_ffi::compositor_nudge_candidates(660.0, 1097.0);
    assert_eq!(
        snug_electron,
        vec![
            (660.0, 1095.0),
            (658.0, 1097.0),
            (660.0, 1099.0),
            (662.0, 1097.0),
            (661.0, 1097.0),
        ]
    );

    // Near minimum dimension (120px): inward subtraction that would dip below 120 is skipped.
    assert_eq!(
        macos_ffi::compositor_nudge_candidates(120.0, 125.0),
        vec![
            (120.0, 123.0),
            (120.0, 127.0),
            (122.0, 125.0),
            (121.0, 125.0),
        ]
    );
    assert_eq!(
        macos_ffi::compositor_nudge_candidates(125.0, 120.0),
        vec![
            (123.0, 120.0),
            (125.0, 122.0),
            (127.0, 120.0),
            (126.0, 120.0),
        ]
    );
    assert_eq!(
        macos_ffi::compositor_nudge_candidates(120.0, 120.0),
        vec![(120.0, 122.0), (122.0, 120.0), (121.0, 120.0)]
    );

    // Tiny or non-finite dimensions are rejected.
    for (w, h) in [
        (119.99, 800.0),
        (800.0, 119.99),
        (-660.0, 1097.0),
        (0.0, 0.0),
        (f64::NAN, 800.0),
        (800.0, f64::INFINITY),
        (800.0, f64::NEG_INFINITY),
    ] {
        assert!(
            macos_ffi::compositor_nudge_candidates(w, h).is_empty(),
            "expected empty candidates for ({w:?}, {h:?})"
        );
    }
}

#[cfg(target_os = "macos")]
#[test]
fn detect_calayerhost_windows_needing_heal_catches_physical_to_snug_move_and_ignores_stable_post_heal(
) {
    use std::collections::BTreeMap;

    let displays = vec![
        (
            4,
            WindowRect {
                x: 0,
                y: 0,
                width: 1920,
                height: 1080,
            },
        ),
        (
            1067,
            WindowRect {
                x: -660,
                y: 0,
                width: 660,
                height: 1161,
            },
        ),
        (
            1068,
            WindowRect {
                x: -1636,
                y: 0,
                width: 976,
                height: 673,
            },
        ),
    ];

    let electron_pid = 4242;
    let electron_wid = 8801;

    let on_physical_rect = WindowRect {
        x: 328,
        y: 101,
        width: 1294,
        height: 840,
    };
    let on_snug_rect = WindowRect {
        x: -660,
        y: 30,
        width: 660,
        height: 1097,
    };
    let on_snug_resized_rect = WindowRect {
        x: -540,
        y: 30,
        width: 540,
        height: 892,
    };

    let phys_host = macos::assign_host_display_id(on_physical_rect, &displays);
    let snug_host = macos::assign_host_display_id(on_snug_rect, &displays);
    assert_eq!(phys_host, Some(4));
    assert_eq!(snug_host, Some(1067));

    let mut snap_phys = BTreeMap::new();
    snap_phys.insert(
        electron_wid,
        macos::CalayerWindowObservation {
            pid: electron_pid,
            host_display_id: phys_host,
            rect: on_physical_rect,
        },
    );

    let mut snap_snug = BTreeMap::new();
    snap_snug.insert(
        electron_wid,
        macos::CalayerWindowObservation {
            pid: electron_pid,
            host_display_id: snug_host,
            rect: on_snug_rect,
        },
    );

    // 1. Moving ElectronApp from Physical Display 4 onto Snug 1067 triggers heal.
    assert_eq!(
        macos::detect_calayerhost_windows_needing_heal(&snap_phys, &snap_snug),
        vec![(electron_pid, electron_wid)]
    );

    // 2. Subsequent poll at the same settled geometry produces no heal (zero infinite loop).
    assert!(macos::detect_calayerhost_windows_needing_heal(&snap_snug, &snap_snug).is_empty());

    // 3. Sub-threshold jitter (<= 12px size, <= 24px pos) on same display is ignored.
    let mut snap_snug_jitter = BTreeMap::new();
    snap_snug_jitter.insert(
        electron_wid,
        macos::CalayerWindowObservation {
            pid: electron_pid,
            host_display_id: snug_host,
            rect: WindowRect {
                x: -658,
                y: 32,
                width: 658,
                height: 1095,
            },
        },
    );
    assert!(
        macos::detect_calayerhost_windows_needing_heal(&snap_snug, &snap_snug_jitter).is_empty()
    );

    // 4. Snug in-place resize on the same display 1067 triggers heal.
    let mut snap_snug_resized = BTreeMap::new();
    snap_snug_resized.insert(
        electron_wid,
        macos::CalayerWindowObservation {
            pid: electron_pid,
            host_display_id: macos::assign_host_display_id(on_snug_resized_rect, &displays),
            rect: on_snug_resized_rect,
        },
    );
    assert_eq!(
        macos::detect_calayerhost_windows_needing_heal(&snap_snug, &snap_snug_resized),
        vec![(electron_pid, electron_wid)]
    );

    // 5. Moving ElectronApp back from Snug 1067 to Physical Display 4 triggers heal again.
    assert_eq!(
        macos::detect_calayerhost_windows_needing_heal(&snap_snug_resized, &snap_phys),
        vec![(electron_pid, electron_wid)]
    );

    // 6. Newly opened/unminimized window triggers heal, and tie-breaking picks center-inside display.
    let mut empty = BTreeMap::new();
    assert_eq!(
        macos::detect_calayerhost_windows_needing_heal(&empty, &snap_snug),
        vec![(electron_pid, electron_wid)]
    );
    empty.clear();

    let tie_displays = vec![
        (
            10,
            WindowRect {
                x: 0,
                y: 0,
                width: 100,
                height: 100,
            },
        ),
        (
            20,
            WindowRect {
                x: 100,
                y: 0,
                width: 100,
                height: 100,
            },
        ),
    ];
    // Equal 50x100 intersection on both displays, center x=125 lies inside display 20.
    let center_on_20 = WindowRect {
        x: 50,
        y: 0,
        width: 150,
        height: 100,
    };
    assert_eq!(
        macos::assign_host_display_id(center_on_20, &tie_displays),
        Some(20)
    );
    // Off-screen rect has no host display.
    assert_eq!(
        macos::assign_host_display_id(
            WindowRect {
                x: 5000,
                y: 5000,
                width: 200,
                height: 200,
            },
            &tie_displays
        ),
        None
    );
}
