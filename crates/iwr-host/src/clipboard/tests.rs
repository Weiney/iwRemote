use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::PngEncoder;
use image::{ExtendedColorType, ImageEncoder};
use iwr_protocol::ClipboardImageMime;

use super::*;

struct FlakyClipboardBackend {
    content: Mutex<String>,
    fail_reads: AtomicBool,
}

impl FlakyClipboardBackend {
    fn new(initial: &str) -> Self {
        Self {
            content: Mutex::new(initial.to_string()),
            fail_reads: AtomicBool::new(false),
        }
    }

    fn set_content(&self, text: &str) {
        *self.content.lock().unwrap() = text.to_string();
    }

    fn set_fail_reads(&self, fail: bool) {
        self.fail_reads.store(fail, Ordering::SeqCst);
    }
}

impl ClipboardBackend for FlakyClipboardBackend {
    fn try_read_text(&self) -> Option<String> {
        if self.fail_reads.load(Ordering::SeqCst) {
            return None;
        }
        Some(self.content.lock().unwrap().clone())
    }

    fn write_text(&self, text: &str) -> bool {
        *self.content.lock().unwrap() = text.to_string();
        true
    }
}

fn encode_test_png(w: u32, h: u32, rgba: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    PngEncoder::new(&mut out)
        .write_image(rgba, w, h, ExtendedColorType::Rgba8)
        .unwrap();
    out
}

fn encode_test_jpeg(w: u32, h: u32, rgb: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    JpegEncoder::new_with_quality(&mut out, 85)
        .write_image(rgb, w, h, ExtendedColorType::Rgb8)
        .unwrap();
    out
}

#[test]
fn poll_host_change_detects_new_text_and_ignores_duplicates_and_empty() {
    let clip = ClipboardManager::new(true);
    assert_eq!(clip.poll_host_change(), None);

    assert!(clip.write_text("hello host"));
    assert_eq!(clip.poll_host_change(), Some("hello host".to_string()));
    assert_eq!(clip.poll_host_change(), None);

    // Clearing clipboard (e.g. non-text copy) updates baseline without broadcasting empty text.
    assert!(clip.write_text(""));
    assert_eq!(clip.poll_host_change(), None);

    // Re-copying the previous text after an empty clipboard is detected as a new change.
    assert!(clip.write_text("hello host"));
    assert_eq!(clip.poll_host_change(), Some("hello host".to_string()));
}

#[test]
fn write_from_controller_suppresses_self_echo() {
    let clip = ClipboardManager::new(true);
    assert!(clip.write_from_controller("from controller"));
    assert_eq!(clip.read_text(), "from controller");
    assert_eq!(
        clip.poll_host_change(),
        None,
        "controller write must not echo back as a host clipboard change"
    );

    assert!(clip.write_text("modified on host"));
    assert_eq!(
        clip.poll_host_change(),
        Some("modified on host".to_string())
    );
}

#[test]
fn transient_lock_failure_does_not_clobber_last_observed() {
    let backend = Arc::new(FlakyClipboardBackend::new("initial secret"));
    let clip = ClipboardManager::with_backend(backend.clone());
    assert_eq!(clip.poll_host_change(), None);

    backend.set_fail_reads(true);
    assert_eq!(clip.try_read_text(), None);
    assert_eq!(clip.poll_host_change_status(), (None, false));

    backend.set_fail_reads(false);
    assert_eq!(
        clip.poll_host_change_status(),
        (None, true),
        "transient None must not overwrite last_observed and trigger stale re-broadcast"
    );

    backend.set_content("brand new text");
    assert_eq!(
        clip.poll_host_change_status(),
        (Some("brand new text".to_string()), true)
    );
}

#[test]
fn one_mib_multibyte_utf8_boundary_truncation() {
    let mut s = "a".repeat(MAX_CLIPBOARD_TEXT_BYTES - 1);
    s.push('🚀');
    s.push_str("tail");
    assert!(s.len() > MAX_CLIPBOARD_TEXT_BYTES);

    let truncated = truncate_utf8(&s, MAX_CLIPBOARD_TEXT_BYTES);
    assert_eq!(truncated.len(), MAX_CLIPBOARD_TEXT_BYTES - 1);
    assert!(truncated.is_ascii());

    let mut cjk = "b".repeat(MAX_CLIPBOARD_TEXT_BYTES - 2);
    cjk.push('中');
    let clip = ClipboardManager::new(true);
    assert!(clip.write_text(&cjk));
    let read_back = clip.read_text();
    assert_eq!(read_back.len(), MAX_CLIPBOARD_TEXT_BYTES - 2);
    assert!(std::str::from_utf8(read_back.as_bytes()).is_ok());
}

#[test]
fn encode_win32_cf_dib_bgra32_writes_bottom_up_header_and_swizzled_rows() {
    // 2x2 RGBA:
    // top row:    (10, 20, 30, 255), (40, 50, 60, 128)
    // bottom row: (70, 80, 90, 200), (1,  2,  3,  4)
    let rgba = [
        10, 20, 30, 255, 40, 50, 60, 128, // row 0 (top)
        70, 80, 90, 200, 1, 2, 3, 4, // row 1 (bottom)
    ];
    let dib = encode_win32_cf_dib_bgra32(2, 2, &rgba);
    assert_eq!(dib.len(), 40 + 16);

    assert_eq!(&dib[0..4], &40u32.to_le_bytes());
    assert_eq!(&dib[4..8], &2i32.to_le_bytes());
    assert_eq!(&dib[8..12], &2i32.to_le_bytes());
    assert_eq!(&dib[12..14], &1u16.to_le_bytes());
    assert_eq!(&dib[14..16], &32u16.to_le_bytes());
    assert_eq!(&dib[16..20], &0u32.to_le_bytes());
    assert_eq!(&dib[20..24], &16u32.to_le_bytes());
    assert_eq!(&dib[24..40], &[0u8; 16]);

    // Bottom row comes first in bottom-up DIB, converted RGBA -> BGRA.
    assert_eq!(
        &dib[40..56],
        &[
            90, 80, 70, 200, 3, 2, 1, 4, // bottom row
            30, 20, 10, 255, 60, 50, 40, 128, // top row
        ]
    );
}

#[test]
fn write_image_from_controller_transcodes_jpeg_and_rejects_mismatch_or_bomb() {
    let clip = ClipboardManager::new(true);
    assert!(clip.write_text("old text"));

    // 1. Valid JPEG is transcoded to valid PNG and clears text without echoing.
    let rgb = [200u8, 100, 50, 10, 20, 30, 40, 80, 120, 255, 0, 255];
    let jpg = encode_test_jpeg(2, 2, &rgb);
    let dims = clip
        .write_image_from_controller(&jpg, ClipboardImageMime::Jpeg)
        .expect("valid jpeg write");
    assert_eq!(dims, (2, 2));
    assert_eq!(clip.read_text(), "");
    assert_eq!(clip.poll_host_change(), None);
    let png = clip.read_image_png().expect("stored png");
    assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
    assert_eq!(clip.last_written_image_dims(), Some((2, 2, png.len())));

    // 2. Mime mismatch is rejected.
    let real_png = encode_test_png(1, 1, &[255, 0, 0, 255]);
    assert!(clip
        .write_image_from_controller(&real_png, ClipboardImageMime::Jpeg)
        .is_err());

    // 3. Dimension bomb (> 64M pixels in PNG IHDR) is rejected before decoding.
    let mut bomb = real_png.clone();
    // Bytes 16..20 = width, 20..24 = height, 29..33 = IHDR CRC32.
    bomb[16..20].copy_from_slice(&10_000u32.to_be_bytes());
    bomb[20..24].copy_from_slice(&10_000u32.to_be_bytes());
    bomb[29..33].copy_from_slice(&0xba4e_6227u32.to_be_bytes());
    let err = clip
        .write_image_from_controller(&bomb, ClipboardImageMime::Png)
        .unwrap_err();
    assert_eq!(err, "image_dimensions_exceed_limit");
}

#[cfg(target_os = "macos")]
#[test]
fn macos_clipboard_backend_wiring_and_env_fake_isolation() {
    struct EnvGuard(Option<String>);
    impl Drop for EnvGuard {
        fn drop(&mut self) {
            match self.0.as_deref() {
                Some(v) => std::env::set_var("IWR_FAKE_CLIPBOARD", v),
                None => std::env::remove_var("IWR_FAKE_CLIPBOARD"),
            }
        }
    }
    let _guard = EnvGuard(std::env::var("IWR_FAKE_CLIPBOARD").ok());
    std::env::set_var("IWR_FAKE_CLIPBOARD", "1");

    let clip = ClipboardManager::new(false);
    assert_eq!(clip.read_current().expect("isolated clipboard"), "");
    assert!(clip.write_text("isolated clipboard text"));
    assert_eq!(clip.read_text(), "isolated clipboard text");

    let _mac_backend = macos::MacosClipboardBackend::new();
    let mut oversized = "a".repeat(MAX_CLIPBOARD_TEXT_BYTES - 2);
    oversized.push('€');
    let preloaded =
        ClipboardManager::with_backend(Arc::new(FlakyClipboardBackend::new(&oversized)));
    let capped = preloaded.read_current().expect("read capped UTF-8");
    assert_eq!(capped.len(), MAX_CLIPBOARD_TEXT_BYTES - 2);
    assert!(capped.is_ascii());
}

#[cfg(target_os = "macos")]
#[test]
fn macos_clipboard_concurrent_instances_serialize_general_pasteboard() {
    let barrier = Arc::new(std::sync::Barrier::new(8));
    let handles: Vec<_> = (0..8)
        .map(|_| {
            let barrier = Arc::clone(&barrier);
            std::thread::spawn(move || {
                let backend = macos::MacosClipboardBackend::new();
                barrier.wait();
                for _ in 0..30 {
                    assert!(backend.try_read_text().is_some());
                    let _ = backend.try_read_image_png();
                }
            })
        })
        .collect();
    for handle in handles {
        handle.join().expect("clipboard reader thread");
    }
}

#[test]
fn poll_host_image_change_and_write_image_suppress_self_echo() {
    let clip = ClipboardManager::new(true);
    assert_eq!(clip.poll_host_image_change(), None);

    let png_a = encode_test_png(2, 1, &[255, 10, 20, 255, 30, 200, 40, 255]);
    let png_b = encode_test_png(1, 2, &[10, 20, 250, 255, 90, 80, 70, 255]);

    // 1. Controller-originated image writes must update last_observed_image_hash and never echo back.
    assert!(clip.write_image(&png_a));
    assert_eq!(
        clip.poll_host_image_change(),
        None,
        "write_image must suppress self-echo on poll_host_image_change"
    );

    clip.write_image_from_controller(&png_b, ClipboardImageMime::Png)
        .expect("controller png write");
    assert_eq!(
        clip.poll_host_image_change(),
        None,
        "write_image_from_controller must suppress self-echo"
    );

    // 2. Local OS image copy (`write_local_image`) is detected once and deduplicated on repeat polls.
    assert!(clip.write_local_image(&png_a));
    let detected = clip.poll_host_image_change().expect("detect local host image");
    assert_eq!(detected, png_a);
    assert_eq!(clip.poll_host_image_change(), None);

    // 3. Replacing clipboard with text clears image digest so re-copying the same image locally emits again.
    assert!(clip.write_text("intervening text"));
    assert_eq!(clip.poll_host_change(), Some("intervening text".to_string()));
    assert_eq!(clip.poll_host_image_change(), None);

    assert!(clip.write_local_image(&png_a));
    assert_eq!(clip.poll_host_image_change(), Some(png_a));
}

#[test]
fn decode_win32_cf_dib_to_png_handles_bgra32_zero_alpha_bgr24_and_bitfields() {
    use super::image_codec::decode_win32_cf_dib_to_png;

    // 1. Roundtrip 2x2 BGRA32 with explicit alpha channel.
    let rgba = [
        10u8, 20, 30, 255, 40, 50, 60, 128, // top row
        70, 80, 90, 200, 1, 2, 3, 255, // bottom row
    ];
    let dib32 = encode_win32_cf_dib_bgra32(2, 2, &rgba);
    let png32 = decode_win32_cf_dib_to_png(&dib32).expect("decode 32bpp DIB");
    let decoded32 = image::load_from_memory(&png32).unwrap().to_rgba8();
    assert_eq!(decoded32.dimensions(), (2, 2));
    assert_eq!(decoded32.as_raw().as_slice(), &rgba);

    // 2. Legacy GDI 32bpp BI_RGB where all alpha bytes are 0 -> normalized to opaque 255.
    let mut gdi_dib = dib32.clone();
    let mut alpha_idx = 43usize;
    while alpha_idx < gdi_dib.len() {
        gdi_dib[alpha_idx] = 0;
        alpha_idx += 4;
    }
    let gdi_png = decode_win32_cf_dib_to_png(&gdi_dib).expect("decode GDI zero-alpha DIB");
    let decoded_gdi = image::load_from_memory(&gdi_png).unwrap().to_rgba8();
    assert!(decoded_gdi.pixels().all(|p| p[3] == 255));
    assert_eq!(&decoded_gdi.as_raw()[0..3], &[10, 20, 30]);

    // 3. 1x1 24bpp BI_RGB with 4-byte row stride padding.
    let mut dib24 = Vec::new();
    dib24.extend_from_slice(&40u32.to_le_bytes());
    dib24.extend_from_slice(&1i32.to_le_bytes());
    dib24.extend_from_slice(&1i32.to_le_bytes());
    dib24.extend_from_slice(&1u16.to_le_bytes());
    dib24.extend_from_slice(&24u16.to_le_bytes());
    dib24.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
    dib24.extend_from_slice(&4u32.to_le_bytes());
    dib24.extend_from_slice(&[0u8; 16]);
    dib24.extend_from_slice(&[0x33, 0x22, 0x11, 0x00]); // BGR + 1 pad byte
    let png24 = decode_win32_cf_dib_to_png(&dib24).expect("decode 24bpp DIB");
    let decoded24 = image::load_from_memory(&png24).unwrap().to_rgba8();
    assert_eq!(decoded24.as_raw().as_slice(), &[0x11, 0x22, 0x33, 0xff]);

    // 4. 1x1 32bpp BI_BITFIELDS (top-down height = -1) with R/G/B masks.
    let mut dib_bf = Vec::new();
    dib_bf.extend_from_slice(&40u32.to_le_bytes());
    dib_bf.extend_from_slice(&1i32.to_le_bytes());
    dib_bf.extend_from_slice(&(-1i32).to_le_bytes());
    dib_bf.extend_from_slice(&1u16.to_le_bytes());
    dib_bf.extend_from_slice(&32u16.to_le_bytes());
    dib_bf.extend_from_slice(&3u32.to_le_bytes()); // BI_BITFIELDS
    dib_bf.extend_from_slice(&4u32.to_le_bytes());
    dib_bf.extend_from_slice(&[0u8; 16]);
    dib_bf.extend_from_slice(&0x00ff_0000u32.to_le_bytes()); // R mask
    dib_bf.extend_from_slice(&0x0000_ff00u32.to_le_bytes()); // G mask
    dib_bf.extend_from_slice(&0x0000_00ffu32.to_le_bytes()); // B mask
    dib_bf.extend_from_slice(&0x00ab_cdef_u32.to_le_bytes());
    let png_bf = decode_win32_cf_dib_to_png(&dib_bf).expect("decode BI_BITFIELDS DIB");
    let decoded_bf = image::load_from_memory(&png_bf).unwrap().to_rgba8();
    assert_eq!(decoded_bf.as_raw().as_slice(), &[0xab, 0xcd, 0xef, 0xff]);

    // 5. Truncated header / pixel payload returns Err cleanly.
    assert!(decode_win32_cf_dib_to_png(&dib32[..20]).is_err());
    assert!(decode_win32_cf_dib_to_png(&dib32[..45]).is_err());
}

#[cfg(target_os = "macos")]
#[test]
fn macos_tiff_pasteboard_data_converts_cleanly_to_png() {
    use objc2_app_kit::NSBitmapImageRep;
    use objc2_foundation::NSData;

    let src_rgba = [
        220u8, 40, 60, 255, 10, 180, 90, 255, // row 0
        30, 70, 240, 255, 250, 210, 20, 255, // row 1
    ];
    let src_png = encode_test_png(2, 2, &src_rgba);
    let png_nsdata = NSData::with_bytes(&src_png);
    // SAFETY: `png_nsdata` is a live `NSData` buffer on this thread; `imageRepWithData:` copies/parses it without retaining raw Rust pointers.
    let rep = unsafe { NSBitmapImageRep::imageRepWithData(&png_nsdata) }
        .expect("NSBitmapImageRep from PNG");
    // SAFETY: `rep` is a valid Objective-C `NSBitmapImageRep` owned on this thread; `TIFFRepresentation` returns autoreleased `Option<Retained<NSData>>`.
    let tiff_data = unsafe { rep.TIFFRepresentation() }.expect("TIFFRepresentation");
    let converted_png =
        macos::convert_macos_tiff_to_png(&tiff_data).expect("convert TIFF NSData to PNG");
    let decoded = image::load_from_memory(&converted_png).unwrap().to_rgba8();
    assert_eq!(decoded.dimensions(), (2, 2));
    assert_eq!(decoded.as_raw().as_slice(), &src_rgba);
}

#[test]
fn linux_clipboard_plans_truncation_png_validation_and_timeout_guards() {
    use super::linux::{
        decode_capped_clipboard_text, decode_validated_clipboard_png, is_display_connection_error,
        png_read_plan, png_write_plan, run_read_cmd, run_write_cmd, text_read_plan,
        text_write_plan, CmdReadOutcome, CmdSpec, CmdWriteOutcome, LINUX_CLIPBOARD_TIMEOUT,
    };
    use std::time::Duration;

    assert!(LINUX_CLIPBOARD_TIMEOUT <= Duration::from_millis(1500));

    // Wayland + XWayland order prefers wl-clipboard then falls back to xclip/xsel.
    let tr = text_read_plan(true, true);
    assert_eq!(tr[0].program, "wl-paste");
    assert_eq!(tr[0].args, &["--no-newline"]);
    assert_eq!(tr[1].program, "xclip");
    assert_eq!(tr[2].program, "xsel");

    let tw = text_write_plan(true, true);
    assert_eq!(tw[0].program, "wl-copy");
    assert_eq!(tw[1].program, "xclip");

    let pr = png_read_plan(true, true);
    assert_eq!(pr[0].args, &["--type", "image/png"]);
    assert_eq!(pr[1].args, &["-o", "-selection", "clipboard", "-t", "image/png"]);

    let pw = png_write_plan(false, true);
    assert_eq!(pw.len(), 1);
    assert_eq!(pw[0].program, "xclip");
    assert_eq!(pw[0].args, &["-i", "-selection", "clipboard", "-t", "image/png"]);

    // Display error detection distinguishes compositor outage from empty clipboard.
    assert!(is_display_connection_error("Error: Can't open display: :0"));
    assert!(is_display_connection_error("Failed to connect to a Wayland server"));
    assert!(!is_display_connection_error("Nothing is copied"));
    assert!(!is_display_connection_error("Error: target image/png not available"));

    // Multibyte UTF-8 truncation at MAX_CLIPBOARD_TEXT_BYTES boundary.
    let mut big = vec![b'x'; MAX_CLIPBOARD_TEXT_BYTES - 1];
    big.extend_from_slice("🚀extra".as_bytes());
    let capped = decode_capped_clipboard_text(&big);
    assert_eq!(capped.len(), MAX_CLIPBOARD_TEXT_BYTES - 1);

    // PNG validation accepts genuine PNG and rejects non-PNG or oversized data.
    let valid_png = encode_test_png(2, 2, &[10, 20, 30, 255, 1, 2, 3, 255, 4, 5, 6, 255, 7, 8, 9, 255]);
    assert_eq!(
        decode_validated_clipboard_png(valid_png.clone()),
        Some(valid_png)
    );
    assert_eq!(decode_validated_clipboard_png(b"not a png".to_vec()), None);
    assert_eq!(decode_validated_clipboard_png(Vec::new()), None);

    // Missing binary returns MissingBinary immediately without hanging on read or write.
    let missing = CmdSpec {
        program: "iwr-nonexistent-clipboard-tool-xyz",
        args: &[],
    };
    assert_eq!(
        run_read_cmd(missing, 1024, Duration::from_millis(200)),
        CmdReadOutcome::MissingBinary
    );
    assert_eq!(
        run_write_cmd(missing, b"hello", Duration::from_millis(200)),
        CmdWriteOutcome::MissingBinary
    );
}
