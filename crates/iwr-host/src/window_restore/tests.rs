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

#[test]
fn healer_gate_clean_startup_idle_and_idle_display_reconfig_ignored() {
    use std::time::{Duration, Instant};

    use super::healer_gate::{CompositorHealerGate, COMPOSITOR_HEALER_COOLDOWN};
    use super::healer_loop::HealerTiming;

    assert_eq!(COMPOSITOR_HEALER_COOLDOWN, Duration::from_secs(10));
    assert!(HealerTiming::PRODUCTION.poll_interval > Duration::ZERO);
    assert!(HealerTiming::PRODUCTION.full_heal_debounce > Duration::ZERO);

    let t0 = Instant::now();
    let gate = Arc::new(CompositorHealerGate::new(COMPOSITOR_HEALER_COOLDOWN));

    // Clean startup begins idle with gen == 0 (no startup FullHeal).
    let initial = gate.snapshot_at(t0);
    assert_eq!(initial.active_visual_sessions, 0);
    assert!(!initial.in_cooldown);
    assert!(!initial.is_active);
    assert_eq!(initial.gen, 0);
    assert!(initial.needs_baseline_seed);

    // Idle display reconfiguration is a strict no-op (does not increment gen or activate).
    assert!(!gate.schedule_heal_if_active_at(t0));
    assert!(!gate.schedule_heal_if_active_at(t0 + Duration::from_secs(5)));
    let after_reconfig = gate.snapshot_at(t0 + Duration::from_secs(5));
    assert_eq!(after_reconfig.gen, 0);
    assert!(!after_reconfig.is_active);
    assert!(!after_reconfig.in_cooldown);
}

#[test]
fn healer_gate_visual_session_refcount_overlap_and_bounded_cooldown_expiry() {
    use std::time::{Duration, Instant};

    use super::healer_gate::CompositorHealerGate;

    let cooldown = Duration::from_secs(10);
    let t0 = Instant::now();
    let gate = Arc::new(CompositorHealerGate::new(cooldown));

    // Idle -> Active (session 1) activates cleanly with needs_baseline_seed=true and gen=0 (no spurious FullHeal).
    let guard1 = gate.acquire_visual_session_at(t0);
    let s1 = gate.snapshot_at(t0);
    assert_eq!(s1.active_visual_sessions, 1);
    assert!(s1.is_active);
    assert!(!s1.in_cooldown);
    assert_eq!(s1.gen, 0);
    assert!(s1.needs_baseline_seed);

    // While active, display reconfig / schedule_compositor_heal is honored.
    assert!(gate.schedule_heal_if_active_at(t0 + Duration::from_secs(1)));
    assert_eq!(gate.snapshot_at(t0 + Duration::from_secs(1)).gen, 1);

    // Overlapping second visual session increments refcount without resetting or entering cooldown.
    let guard2 = gate.acquire_visual_session_at(t0 + Duration::from_secs(2));
    assert_eq!(
        gate.snapshot_at(t0 + Duration::from_secs(2))
            .active_visual_sessions,
        2
    );

    // First session disconnects: still active (refcount == 1), NOT in cooldown yet.
    guard1.release_at(t0 + Duration::from_secs(3));
    let s_overlap = gate.snapshot_at(t0 + Duration::from_secs(3));
    assert_eq!(s_overlap.active_visual_sessions, 1);
    assert!(s_overlap.is_active);
    assert!(!s_overlap.in_cooldown);

    // Last session disconnects at t = 4s: enters bounded 10s cooldown [4s, 14s).
    let t_disconnect = t0 + Duration::from_secs(4);
    guard2.release_at(t_disconnect);
    let s_cool = gate.snapshot_at(t_disconnect + Duration::from_secs(9));
    assert_eq!(s_cool.active_visual_sessions, 0);
    assert!(s_cool.in_cooldown);
    assert!(s_cool.is_active);
    assert!(gate.schedule_heal_if_active_at(t_disconnect + Duration::from_secs(9)));
    assert_eq!(
        gate.snapshot_at(t_disconnect + Duration::from_secs(9)).gen,
        2
    );

    // Once cooldown expires at t = 14s, gate returns to idle and ignores display reconfigs.
    let t_expired = t_disconnect + cooldown;
    let s_idle = gate.snapshot_at(t_expired);
    assert_eq!(s_idle.active_visual_sessions, 0);
    assert!(!s_idle.in_cooldown);
    assert!(!s_idle.is_active);
    assert!(!gate.schedule_heal_if_active_at(t_expired));
    assert_eq!(gate.snapshot_at(t_expired).gen, 2);

    // Defensive extra release cannot underflow below 0 or re-open cooldown.
    gate.release_visual_session_at(t_expired + Duration::from_secs(1));
    let s_after_extra = gate.snapshot_at(t_expired + Duration::from_secs(1));
    assert_eq!(s_after_extra.active_visual_sessions, 0);
    assert!(!s_after_extra.is_active);
    assert!(!s_after_extra.in_cooldown);

    // Re-acquiring after cooldown expiry transitions Idle -> Active and requests clean baseline seed.
    let guard3 = gate.acquire_visual_session_at(t_expired + Duration::from_secs(2));
    let s_re = gate.snapshot_at(t_expired + Duration::from_secs(2));
    assert_eq!(s_re.active_visual_sessions, 1);
    assert!(s_re.is_active);
    assert!(s_re.needs_baseline_seed);
    assert_eq!(s_re.gen, 2);
    guard3.release_at(t_expired + Duration::from_secs(3));
}

#[test]
fn window_restore_crash_marker_recovery_opens_bounded_healer_cooldown_and_drop_safety() {
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    use super::healer_gate::COMPOSITOR_HEALER_COOLDOWN;

    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "iwr-healer-crash-marker-test-{}-{nonce}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    let marker_path = dir.join("window-baseline-restore.json");

    // 1. Clean startup (no marker file) stays idle and ignores idle schedule_compositor_heal.
    let clean_mgr = WindowRestoreManager::new_with_marker_path(false, Some(marker_path.clone()));
    let clean_gate = clean_mgr
        .healer_gate
        .as_ref()
        .expect("non-fake manager in test must have healer gate");
    assert!(!clean_mgr.recover_from_crash_marker_with(|_| {}));
    clean_mgr.schedule_compositor_heal();
    let clean_snap = clean_gate.snapshot_at(Instant::now());
    assert!(!clean_snap.is_active);
    assert!(!clean_snap.in_cooldown);
    assert_eq!(clean_snap.gen, 0);

    // 2. Abrupt drop / panic unwind releases visual session guard back to 0 and enters cooldown.
    let outer_guard = clean_mgr.acquire_visual_session_guard();
    assert_eq!(clean_gate.snapshot_at(Instant::now()).active_visual_sessions, 1);
    let unwind = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _inner_guard = clean_mgr.acquire_visual_session_guard();
        assert_eq!(
            clean_gate.snapshot_at(Instant::now()).active_visual_sessions,
            2
        );
        panic!("simulated abrupt session abort");
    }));
    assert!(unwind.is_err());
    assert_eq!(clean_gate.snapshot_at(Instant::now()).active_visual_sessions, 1);
    drop(outer_guard);
    let post_drop_now = Instant::now();
    let post_drop = clean_gate.snapshot_at(post_drop_now);
    assert_eq!(post_drop.active_visual_sessions, 0);
    assert!(post_drop.in_cooldown);
    assert!(!clean_gate.is_active_at(post_drop_now + COMPOSITOR_HEALER_COOLDOWN + Duration::from_secs(1)));

    // 3. Persist a crash marker, drop manager without restore_and_clear, and construct a fresh manager.
    assert!(clean_mgr.capture_if_empty_with(WindowBaseline::default));
    assert!(marker_path.exists());
    drop(clean_mgr);

    let crash_mgr = WindowRestoreManager::new_with_marker_path(false, Some(marker_path.clone()));
    let crash_gate = crash_mgr
        .healer_gate
        .as_ref()
        .expect("non-fake manager in test must have healer gate");
    assert!(crash_mgr.has_pending_crash_marker());
    // Before recover_from_crash_marker runs, healer is still parked idle.
    assert!(!crash_gate.snapshot_at(Instant::now()).is_active);
    assert_eq!(crash_gate.snapshot_at(Instant::now()).gen, 0);

    // Running real crash-baseline recovery opens the bounded cooldown window and schedules heal.
    assert!(crash_mgr.recover_from_crash_marker_with(|_| {}));
    let recovered_now = Instant::now();
    let recovered_snap = crash_gate.snapshot_at(recovered_now);
    assert_eq!(recovered_snap.active_visual_sessions, 0);
    assert!(recovered_snap.in_cooldown);
    assert!(recovered_snap.is_active);
    assert_eq!(recovered_snap.gen, 1);
    // And returns to sleeping idle once bounded cooldown expires.
    assert!(!crash_gate.is_active_at(recovered_now + COMPOSITOR_HEALER_COOLDOWN + Duration::from_secs(1)));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn healer_loop_idle_sleep_baseline_seed_active_heal_and_cooldown_return_to_idle() {
    use std::collections::BTreeMap;
    use std::sync::{Condvar, Mutex};
    use std::time::{Duration, Instant};

    use super::healer_gate::{CalayerWindowObservation, CompositorHealerGate};
    use super::healer_loop::{run_healer_loop_with_ops, HealerOps, HealerTiming};

    #[derive(Default)]
    struct FakeState {
        displays: Vec<(u32, WindowRect)>,
        windows: BTreeMap<u32, CalayerWindowObservation>,
        mouse_down: bool,
        display_calls: usize,
        snapshot_calls: usize,
        full_heal_calls: usize,
        targeted_heals: Vec<Vec<(i32, u32)>>,
    }

    struct FakeHealerShared {
        state: Mutex<FakeState>,
        cv: Condvar,
    }

    impl FakeHealerShared {
        fn wait_until<F: Fn(&FakeState) -> bool>(&self, timeout: Duration, pred: F) -> bool {
            let mut st = self.state.lock().unwrap();
            let deadline = Instant::now() + timeout;
            while !pred(&st) {
                let now = Instant::now();
                if now >= deadline {
                    return false;
                }
                let (next, _) = self
                    .cv
                    .wait_timeout(st, deadline.saturating_duration_since(now))
                    .unwrap();
                st = next;
            }
            true
        }
    }

    struct FakeOps(Arc<FakeHealerShared>);

    impl HealerOps for FakeOps {
        fn active_displays_with_bounds(&mut self) -> Vec<(u32, WindowRect)> {
            let mut st = self.0.state.lock().unwrap();
            st.display_calls += 1;
            let out = st.displays.clone();
            self.0.cv.notify_all();
            out
        }

        fn snapshot_calayerhost_windows(
            &mut self,
            _displays: &[(u32, WindowRect)],
        ) -> BTreeMap<u32, CalayerWindowObservation> {
            let mut st = self.0.state.lock().unwrap();
            st.snapshot_calls += 1;
            let out = st.windows.clone();
            self.0.cv.notify_all();
            out
        }

        fn is_left_mouse_button_down(&mut self) -> bool {
            self.0.state.lock().unwrap().mouse_down
        }

        fn heal_calayerhost_windows(&mut self) {
            let mut st = self.0.state.lock().unwrap();
            st.full_heal_calls += 1;
            self.0.cv.notify_all();
        }

        fn heal_specific_calayerhost_windows(&mut self, targets: &[(i32, u32)]) {
            let mut st = self.0.state.lock().unwrap();
            st.targeted_heals.push(targets.to_vec());
            self.0.cv.notify_all();
        }
    }

    let wait_for_idle_waits = |gate: &CompositorHealerGate, min_waits: u64| -> bool {
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if gate.snapshot_at(Instant::now()).idle_waits >= min_waits {
                return true;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        false
    };

    let mut initial_windows = BTreeMap::new();
    initial_windows.insert(
        9001,
        CalayerWindowObservation {
            pid: 4242,
            host_display_id: Some(1),
            rect: WindowRect {
                x: 100,
                y: 80,
                width: 1200,
                height: 800,
            },
        },
    );

    let shared = Arc::new(FakeHealerShared {
        state: Mutex::new(FakeState {
            displays: vec![(
                1,
                WindowRect {
                    x: 0,
                    y: 0,
                    width: 1920,
                    height: 1080,
                },
            )],
            windows: initial_windows,
            ..Default::default()
        }),
        cv: Condvar::new(),
    });

    let timing = HealerTiming {
        poll_interval: Duration::from_millis(5),
        full_heal_debounce: Duration::from_millis(5),
        full_heal_second_pass: Duration::from_millis(8),
        targeted_settle: Duration::from_millis(5),
        targeted_second_pass: Duration::from_millis(8),
    };
    let gate = Arc::new(CompositorHealerGate::new(Duration::from_millis(45)));
    let thread_gate = Arc::clone(&gate);
    let thread_shared = Arc::clone(&shared);
    let handle = std::thread::spawn(move || {
        run_healer_loop_with_ops(thread_gate, timing, FakeOps(thread_shared));
    });

    // 1. Clean startup parks immediately on Condvar::wait with ZERO OS calls and ZERO heals.
    assert!(
        wait_for_idle_waits(&gate, 1),
        "healer loop must enter idle Condvar::wait on clean startup"
    );
    assert!(!gate.schedule_heal_if_active());
    std::thread::sleep(Duration::from_millis(30));
    {
        let st = shared.state.lock().unwrap();
        assert_eq!(st.display_calls, 0);
        assert_eq!(st.snapshot_calls, 0);
        assert_eq!(st.full_heal_calls, 0);
        assert!(st.targeted_heals.is_empty());
    }

    // 2. Idle -> Active seeds last_calayer_windows cleanly without nudging the untouched window.
    let session_guard = gate.acquire_visual_session();
    assert!(
        shared.wait_until(Duration::from_secs(2), |st| st.snapshot_calls >= 3),
        "active visual session should seed baseline and run active polls"
    );
    {
        let st = shared.state.lock().unwrap();
        assert_eq!(
            st.full_heal_calls, 0,
            "idle -> active transition must not fire spurious FullHeal"
        );
        assert!(
            st.targeted_heals.is_empty(),
            "untouched existing CALayerHost window must not be nudged on idle -> active seed"
        );
    }

    // 3. Moving the CALayerHost window while active triggers TargetedHeal for that exact window.
    {
        let mut st = shared.state.lock().unwrap();
        st.windows.get_mut(&9001).unwrap().rect.x = 300;
    }
    assert!(
        shared.wait_until(Duration::from_secs(2), |st| !st.targeted_heals.is_empty()),
        "moving window during active visual session must trigger TargetedHeal"
    );
    assert_eq!(
        shared.state.lock().unwrap().targeted_heals[0],
        vec![(4242, 9001)]
    );

    // 4. Display reconfiguration / explicit schedule while active triggers FullHeal.
    assert!(gate.schedule_heal_if_active());
    assert!(
        shared.wait_until(Duration::from_secs(2), |st| st.full_heal_calls >= 1),
        "schedule_heal_if_active while active must run FullHeal"
    );

    // 5. Dropping last visual session enters bounded cooldown, then returns to sleeping idle.
    let idle_before_disconnect = gate.snapshot_at(Instant::now()).idle_waits;
    drop(session_guard);
    assert!(
        wait_for_idle_waits(&gate, idle_before_disconnect + 1),
        "healer loop must return to sleeping idle once bounded cooldown expires"
    );
    let (disp_at_idle, snap_at_idle, full_at_idle, targeted_at_idle) = {
        let st = shared.state.lock().unwrap();
        (
            st.display_calls,
            st.snapshot_calls,
            st.full_heal_calls,
            st.targeted_heals.len(),
        )
    };
    // Even after 6x poll_interval while idle, ZERO additional OS calls occur.
    std::thread::sleep(Duration::from_millis(30));
    {
        let st = shared.state.lock().unwrap();
        assert_eq!(st.display_calls, disp_at_idle);
        assert_eq!(st.snapshot_calls, snap_at_idle);
        assert_eq!(st.full_heal_calls, full_at_idle);
        assert_eq!(st.targeted_heals.len(), targeted_at_idle);
    }

    // 6. Crash-baseline / post-restore bounded cooldown triggers FullHeal and returns to idle.
    let full_before_crash = shared.state.lock().unwrap().full_heal_calls;
    let idle_before_crash = gate.snapshot_at(Instant::now()).idle_waits;
    gate.enter_cooldown_and_schedule_heal();
    assert!(
        shared.wait_until(Duration::from_secs(2), |st| st.full_heal_calls
            > full_before_crash),
        "bounded post-restore/crash cooldown must trigger FullHeal"
    );
    assert!(
        wait_for_idle_waits(&gate, idle_before_crash + 1),
        "healer loop must return to sleeping idle after crash-restore cooldown expires"
    );

    gate.stop();
    handle.join().expect("healer loop thread should exit cleanly");
}
