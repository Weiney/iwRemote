use iwr_protocol::{Platform, SpecialAction};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WinKeyMapping {
    pub scan: u16,
    pub extended: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AsciiVkChord {
    pub vk: u16,
    pub scan: u16,
    pub shift: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Win32CharEncoding {
    VkChord(AsciiVkChord),
    Unicode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Win32KeyStroke {
    Scancode { scan: u16, extended: bool, down: bool },
    Vk { vk: u16, scan: u16, down: bool },
    Unicode { unit: u16, down: bool },
}

pub const WIN32_VK_SHIFT: u16 = 0x10;
pub const WIN32_SHIFT_LEFT_SCAN: u16 = 0x2A;
pub const WIN32_VK_CAPITAL: u16 = 0x14;
pub const WIN32_CAPS_LOCK_SCAN: u16 = 0x3A;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TextSegment {
    Text(String),
    Key(&'static str),
}

struct KeyRow {
    code: &'static str,
    win: Option<u16>,
    mac: Option<u16>,
    evdev: Option<u16>,
}

const fn row(code: &'static str, win: Option<u16>, mac: Option<u16>, evdev: Option<u16>) -> KeyRow {
    KeyRow {
        code,
        win,
        mac,
        evdev,
    }
}

const KEY_TABLE: &[KeyRow] = &[
    // Letters
    row("KeyA", Some(0x1e), Some(0x00), Some(30)),
    row("KeyB", Some(0x30), Some(0x0b), Some(48)),
    row("KeyC", Some(0x2e), Some(0x08), Some(46)),
    row("KeyD", Some(0x20), Some(0x02), Some(32)),
    row("KeyE", Some(0x12), Some(0x0e), Some(18)),
    row("KeyF", Some(0x21), Some(0x03), Some(33)),
    row("KeyG", Some(0x22), Some(0x05), Some(34)),
    row("KeyH", Some(0x23), Some(0x04), Some(35)),
    row("KeyI", Some(0x17), Some(0x22), Some(23)),
    row("KeyJ", Some(0x24), Some(0x26), Some(36)),
    row("KeyK", Some(0x25), Some(0x28), Some(37)),
    row("KeyL", Some(0x26), Some(0x25), Some(38)),
    row("KeyM", Some(0x32), Some(0x2e), Some(50)),
    row("KeyN", Some(0x31), Some(0x2d), Some(49)),
    row("KeyO", Some(0x18), Some(0x1f), Some(24)),
    row("KeyP", Some(0x19), Some(0x23), Some(25)),
    row("KeyQ", Some(0x10), Some(0x0c), Some(16)),
    row("KeyR", Some(0x13), Some(0x0f), Some(19)),
    row("KeyS", Some(0x1f), Some(0x01), Some(31)),
    row("KeyT", Some(0x14), Some(0x11), Some(20)),
    row("KeyU", Some(0x16), Some(0x20), Some(22)),
    row("KeyV", Some(0x2f), Some(0x09), Some(47)),
    row("KeyW", Some(0x11), Some(0x0d), Some(17)),
    row("KeyX", Some(0x2d), Some(0x07), Some(45)),
    row("KeyY", Some(0x15), Some(0x10), Some(21)),
    row("KeyZ", Some(0x2c), Some(0x06), Some(44)),
    // Digits
    row("Digit1", Some(0x02), Some(0x12), Some(2)),
    row("Digit2", Some(0x03), Some(0x13), Some(3)),
    row("Digit3", Some(0x04), Some(0x14), Some(4)),
    row("Digit4", Some(0x05), Some(0x15), Some(5)),
    row("Digit5", Some(0x06), Some(0x17), Some(6)),
    row("Digit6", Some(0x07), Some(0x16), Some(7)),
    row("Digit7", Some(0x08), Some(0x1a), Some(8)),
    row("Digit8", Some(0x09), Some(0x1c), Some(9)),
    row("Digit9", Some(0x0a), Some(0x19), Some(10)),
    row("Digit0", Some(0x0b), Some(0x1d), Some(11)),
    // Main keyboard & punctuation
    row("Enter", Some(0x1c), Some(0x24), Some(28)),
    row("Escape", Some(0x01), Some(0x35), Some(1)),
    row("Backspace", Some(0x0e), Some(0x33), Some(14)),
    row("Tab", Some(0x0f), Some(0x30), Some(15)),
    row("Space", Some(0x39), Some(0x31), Some(57)),
    row("Minus", Some(0x0c), Some(0x1b), Some(12)),
    row("Equal", Some(0x0d), Some(0x18), Some(13)),
    row("BracketLeft", Some(0x1a), Some(0x21), Some(26)),
    row("BracketRight", Some(0x1b), Some(0x1e), Some(27)),
    row("Backslash", Some(0x2b), Some(0x2a), Some(43)),
    row("Semicolon", Some(0x27), Some(0x29), Some(39)),
    row("Quote", Some(0x28), Some(0x27), Some(40)),
    row("Backquote", Some(0x29), Some(0x32), Some(41)),
    row("Comma", Some(0x33), Some(0x2b), Some(51)),
    row("Period", Some(0x34), Some(0x2f), Some(52)),
    row("Slash", Some(0x35), Some(0x2c), Some(53)),
    row("CapsLock", Some(0x3a), Some(0x39), Some(58)),
    row("IntlBackslash", Some(0x56), Some(0x0a), Some(86)),
    row("IntlRo", Some(0x73), Some(0x5e), Some(89)),
    row("IntlYen", Some(0x7d), Some(0x5d), Some(124)),
    // Function keys
    row("F1", Some(0x3b), Some(0x7a), Some(59)),
    row("F2", Some(0x3c), Some(0x78), Some(60)),
    row("F3", Some(0x3d), Some(0x63), Some(61)),
    row("F4", Some(0x3e), Some(0x76), Some(62)),
    row("F5", Some(0x3f), Some(0x60), Some(63)),
    row("F6", Some(0x40), Some(0x61), Some(64)),
    row("F7", Some(0x41), Some(0x62), Some(65)),
    row("F8", Some(0x42), Some(0x64), Some(66)),
    row("F9", Some(0x43), Some(0x65), Some(67)),
    row("F10", Some(0x44), Some(0x6d), Some(68)),
    row("F11", Some(0x57), Some(0x67), Some(87)),
    row("F12", Some(0x58), Some(0x6f), Some(88)),
    row("F13", Some(0x64), Some(0x69), Some(183)),
    row("F14", Some(0x65), Some(0x6b), Some(184)),
    row("F15", Some(0x66), Some(0x71), Some(185)),
    row("F16", Some(0x67), Some(0x6a), Some(186)),
    row("F17", Some(0x68), Some(0x40), Some(187)),
    row("F18", Some(0x69), Some(0x4f), Some(188)),
    row("F19", Some(0x6a), Some(0x50), Some(189)),
    row("F20", Some(0x6b), Some(0x5a), Some(190)),
    row("F21", Some(0x6c), None, Some(191)),
    row("F22", Some(0x6d), None, Some(192)),
    row("F23", Some(0x6e), None, Some(193)),
    row("F24", Some(0x76), None, Some(194)),
    // Navigation & control pad
    row("PrintScreen", Some(0xe037), Some(0x69), Some(99)),
    row("ScrollLock", Some(0x46), Some(0x6b), Some(70)),
    row("Pause", Some(0xe11d), Some(0x71), Some(119)),
    row("Insert", Some(0xe052), Some(0x72), Some(110)),
    row("Delete", Some(0xe053), Some(0x75), Some(111)),
    row("Home", Some(0xe047), Some(0x73), Some(102)),
    row("End", Some(0xe04f), Some(0x77), Some(107)),
    row("PageUp", Some(0xe049), Some(0x74), Some(104)),
    row("PageDown", Some(0xe051), Some(0x79), Some(109)),
    row("ArrowRight", Some(0xe04d), Some(0x7c), Some(106)),
    row("ArrowLeft", Some(0xe04b), Some(0x7b), Some(105)),
    row("ArrowDown", Some(0xe050), Some(0x7d), Some(108)),
    row("ArrowUp", Some(0xe048), Some(0x7e), Some(103)),
    row("ContextMenu", Some(0xe05d), Some(0x6e), Some(127)),
    // Numpad
    row("NumLock", Some(0xe045), Some(0x47), Some(69)),
    row("NumpadDivide", Some(0xe035), Some(0x4b), Some(98)),
    row("NumpadMultiply", Some(0x37), Some(0x43), Some(55)),
    row("NumpadSubtract", Some(0x4a), Some(0x4e), Some(74)),
    row("NumpadAdd", Some(0x4e), Some(0x45), Some(78)),
    row("NumpadEnter", Some(0xe01c), Some(0x4c), Some(96)),
    row("Numpad1", Some(0x4f), Some(0x53), Some(79)),
    row("Numpad2", Some(0x50), Some(0x54), Some(80)),
    row("Numpad3", Some(0x51), Some(0x55), Some(81)),
    row("Numpad4", Some(0x4b), Some(0x56), Some(75)),
    row("Numpad5", Some(0x4c), Some(0x57), Some(76)),
    row("Numpad6", Some(0x4d), Some(0x58), Some(77)),
    row("Numpad7", Some(0x47), Some(0x59), Some(71)),
    row("Numpad8", Some(0x48), Some(0x5b), Some(72)),
    row("Numpad9", Some(0x49), Some(0x5c), Some(73)),
    row("Numpad0", Some(0x52), Some(0x52), Some(82)),
    row("NumpadDecimal", Some(0x53), Some(0x41), Some(83)),
    row("NumpadEqual", Some(0x59), Some(0x51), Some(117)),
    row("NumpadComma", Some(0x7e), Some(0x5f), Some(121)),
    // Modifiers
    row("ControlLeft", Some(0x1d), Some(0x3b), Some(29)),
    row("ShiftLeft", Some(0x2a), Some(0x38), Some(42)),
    row("AltLeft", Some(0x38), Some(0x3a), Some(56)),
    row("MetaLeft", Some(0xe05b), Some(0x37), Some(125)),
    row("ControlRight", Some(0xe01d), Some(0x3e), Some(97)),
    row("ShiftRight", Some(0x36), Some(0x3c), Some(54)),
    row("AltRight", Some(0xe038), Some(0x3d), Some(100)),
    row("MetaRight", Some(0xe05c), Some(0x36), Some(126)),
    // Media keys
    row("AudioVolumeMute", Some(0xe020), Some(0x4a), Some(113)),
    row("AudioVolumeDown", Some(0xe02e), Some(0x49), Some(114)),
    row("AudioVolumeUp", Some(0xe030), Some(0x48), Some(115)),
    row("MediaTrackNext", Some(0xe019), None, Some(163)),
    row("MediaTrackPrevious", Some(0xe010), None, Some(165)),
    row("MediaStop", Some(0xe024), None, Some(166)),
    row("MediaPlayPause", Some(0xe022), None, Some(164)),
];

fn lookup_row(code: &str) -> Option<&'static KeyRow> {
    KEY_TABLE.iter().find(|r| r.code == code)
}

pub fn dom_code_to_win32(code: &str) -> Option<WinKeyMapping> {
    let raw = lookup_row(code)?.win?;
    let extended = (raw & 0xff00) == 0xe000;
    let scan = if extended { raw & 0x00ff } else { raw };
    Some(WinKeyMapping { scan, extended })
}

pub fn dom_code_to_macos(code: &str) -> Option<u16> {
    lookup_row(code)?.mac
}

pub fn dom_code_to_evdev(code: &str) -> Option<u16> {
    lookup_row(code)?.evdev
}

pub fn dom_code_to_x11(code: &str) -> Option<u8> {
    let evdev = dom_code_to_evdev(code)?;
    u8::try_from(evdev.checked_add(8)?).ok()
}

pub fn is_supported_code(code: &str) -> bool {
    lookup_row(code).is_some()
}

pub fn encode_ascii_vk_chord(ch: char) -> Option<AsciiVkChord> {
    let (vk, scan, shift) = match ch {
        ' ' => (0x20, 0x39, false),
        '0' => (0x30, 0x0b, false),
        '1' => (0x31, 0x02, false),
        '2' => (0x32, 0x03, false),
        '3' => (0x33, 0x04, false),
        '4' => (0x34, 0x05, false),
        '5' => (0x35, 0x06, false),
        '6' => (0x36, 0x07, false),
        '7' => (0x37, 0x08, false),
        '8' => (0x38, 0x09, false),
        '9' => (0x39, 0x0a, false),
        '!' => (0x31, 0x02, true),
        '@' => (0x32, 0x03, true),
        '#' => (0x33, 0x04, true),
        '$' => (0x34, 0x05, true),
        '%' => (0x35, 0x06, true),
        '^' => (0x36, 0x07, true),
        '&' => (0x37, 0x08, true),
        '*' => (0x38, 0x09, true),
        '(' => (0x39, 0x0a, true),
        ')' => (0x30, 0x0b, true),
        '-' => (0xbd, 0x0c, false),
        '_' => (0xbd, 0x0c, true),
        '=' => (0xbb, 0x0d, false),
        '+' => (0xbb, 0x0d, true),
        '[' => (0xdb, 0x1a, false),
        '{' => (0xdb, 0x1a, true),
        ']' => (0xdd, 0x1b, false),
        '}' => (0xdd, 0x1b, true),
        '\\' => (0xdc, 0x2b, false),
        '|' => (0xdc, 0x2b, true),
        ';' => (0xba, 0x27, false),
        ':' => (0xba, 0x27, true),
        '\'' => (0xde, 0x28, false),
        '"' => (0xde, 0x28, true),
        '`' => (0xc0, 0x29, false),
        '~' => (0xc0, 0x29, true),
        ',' => (0xbc, 0x33, false),
        '<' => (0xbc, 0x33, true),
        '.' => (0xbe, 0x34, false),
        '>' => (0xbe, 0x34, true),
        '/' => (0xbf, 0x35, false),
        '?' => (0xbf, 0x35, true),
        'a'..='z' | 'A'..='Z' => {
            let upper = ch.to_ascii_uppercase();
            let scan = match upper {
                'A' => 0x1e,
                'B' => 0x30,
                'C' => 0x2e,
                'D' => 0x20,
                'E' => 0x12,
                'F' => 0x21,
                'G' => 0x22,
                'H' => 0x23,
                'I' => 0x17,
                'J' => 0x24,
                'K' => 0x25,
                'L' => 0x26,
                'M' => 0x32,
                'N' => 0x31,
                'O' => 0x18,
                'P' => 0x19,
                'Q' => 0x10,
                'R' => 0x13,
                'S' => 0x1f,
                'T' => 0x14,
                'U' => 0x16,
                'V' => 0x2f,
                'W' => 0x11,
                'X' => 0x2d,
                'Y' => 0x15,
                'Z' => 0x2c,
                _ => return None,
            };
            (upper as u16, scan, ch.is_ascii_uppercase())
        }
        _ => return None,
    };
    Some(AsciiVkChord { vk, scan, shift })
}

pub fn build_win32_text_strokes_with<F>(
    text: &str,
    max_batch: usize,
    shift_scan: u16,
    mut resolve_char: F,
) -> Vec<Vec<Win32KeyStroke>>
where
    F: FnMut(char) -> Win32CharEncoding,
{
    let cap = max_batch.max(4);
    let capped = truncate_text_chars(text, MAX_TYPE_TEXT_CHARS);
    let mut batches: Vec<Vec<Win32KeyStroke>> = Vec::new();
    let mut current: Vec<Win32KeyStroke> = Vec::with_capacity(cap);

    let flush = |batches: &mut Vec<Vec<Win32KeyStroke>>, current: &mut Vec<Win32KeyStroke>| {
        if !current.is_empty() {
            batches.push(std::mem::take(current));
        }
    };

    for seg in segment_text(capped) {
        match seg {
            TextSegment::Key(code) => {
                if let Some(mapping) = dom_code_to_win32(code) {
                    if current.len() + 2 > cap {
                        flush(&mut batches, &mut current);
                    }
                    current.push(Win32KeyStroke::Scancode {
                        scan: mapping.scan,
                        extended: mapping.extended,
                        down: true,
                    });
                    current.push(Win32KeyStroke::Scancode {
                        scan: mapping.scan,
                        extended: mapping.extended,
                        down: false,
                    });
                }
            }
            TextSegment::Text(run) => {
                for ch in run.chars() {
                    match resolve_char(ch) {
                        Win32CharEncoding::VkChord(chord) => {
                            let needed = if chord.shift { 4 } else { 2 };
                            if current.len() + needed > cap {
                                flush(&mut batches, &mut current);
                            }
                            if chord.shift {
                                current.push(Win32KeyStroke::Vk {
                                    vk: WIN32_VK_SHIFT,
                                    scan: shift_scan,
                                    down: true,
                                });
                            }
                            current.push(Win32KeyStroke::Vk {
                                vk: chord.vk,
                                scan: chord.scan,
                                down: true,
                            });
                            current.push(Win32KeyStroke::Vk {
                                vk: chord.vk,
                                scan: chord.scan,
                                down: false,
                            });
                            if chord.shift {
                                current.push(Win32KeyStroke::Vk {
                                    vk: WIN32_VK_SHIFT,
                                    scan: shift_scan,
                                    down: false,
                                });
                            }
                        }
                        Win32CharEncoding::Unicode => {
                            let mut units = [0u16; 2];
                            let slice = ch.encode_utf16(&mut units);
                            let needed = slice.len() * 2;
                            if current.len() + needed > cap {
                                flush(&mut batches, &mut current);
                            }
                            for unit in slice.iter().copied() {
                                current.push(Win32KeyStroke::Unicode { unit, down: true });
                                current.push(Win32KeyStroke::Unicode { unit, down: false });
                            }
                        }
                    }
                }
            }
        }
    }
    flush(&mut batches, &mut current);
    batches
}

pub const MAX_TYPE_TEXT_CHARS: usize = 4096;

pub fn truncate_text_chars(s: &str, max_chars: usize) -> &str {
    match s.char_indices().nth(max_chars) {
        Some((byte_idx, _)) => &s[..byte_idx],
        None => s,
    }
}

pub fn chunk_utf16_preserving_surrogates(units: &[u16], max_chunk: usize) -> Vec<&[u16]> {
    let cap = max_chunk.max(2);
    let mut chunks = Vec::new();
    let mut start = 0;
    while start < units.len() {
        let mut end = (start + cap).min(units.len());
        if end < units.len() && (0xd800..=0xdbff).contains(&units[end - 1]) && end > start + 1 {
            end -= 1;
        }
        chunks.push(&units[start..end]);
        start = end;
    }
    chunks
}

pub fn segment_text(text: &str) -> Vec<TextSegment> {
    let mut out = Vec::new();
    let mut run = String::new();
    let mut chars = text.chars().peekable();

    let flush = |out: &mut Vec<TextSegment>, run: &mut String| {
        if !run.is_empty() {
            out.push(TextSegment::Text(std::mem::take(run)));
        }
    };

    while let Some(ch) = chars.next() {
        if ch == '\r' || ch == '\n' {
            flush(&mut out, &mut run);
            out.push(TextSegment::Key("Enter"));
            if ch == '\r' && chars.peek() == Some(&'\n') {
                let _ = chars.next();
            }
        } else if ch == '\t' {
            flush(&mut out, &mut run);
            out.push(TextSegment::Key("Tab"));
        } else if ch < ' ' || ch == '\u{007f}' {
            // Drop C0 and DEL control characters.
        } else {
            run.push(ch);
        }
    }
    flush(&mut out, &mut run);
    out
}

pub fn special_action_chord(platform: Platform, action: SpecialAction) -> &'static [&'static str] {
    match platform {
        Platform::Macos => match action {
            SpecialAction::CtrlAltDel | SpecialAction::TaskManager => {
                &["MetaLeft", "AltLeft", "Escape"]
            }
            SpecialAction::LockScreen => &["ControlLeft", "MetaLeft", "KeyQ"],
            SpecialAction::ShowDesktop => &["F11"],
            SpecialAction::AltTab => &["MetaLeft", "Tab"],
            SpecialAction::Win => &["MetaLeft", "Space"],
            SpecialAction::PrintScreen => &["MetaLeft", "ShiftLeft", "Digit3"],
        },
        Platform::Linux => match action {
            SpecialAction::CtrlAltDel => &["ControlLeft", "AltLeft", "Delete"],
            SpecialAction::LockScreen => &["MetaLeft", "KeyL"],
            SpecialAction::TaskManager => &["ControlLeft", "ShiftLeft", "Escape"],
            SpecialAction::ShowDesktop => &["MetaLeft", "KeyD"],
            SpecialAction::AltTab => &["AltLeft", "Tab"],
            SpecialAction::Win => &["MetaLeft"],
            SpecialAction::PrintScreen => &["PrintScreen"],
        },
        _ => match action {
            SpecialAction::CtrlAltDel | SpecialAction::TaskManager => {
                &["ControlLeft", "ShiftLeft", "Escape"]
            }
            SpecialAction::LockScreen => &["MetaLeft", "KeyL"],
            SpecialAction::ShowDesktop => &["MetaLeft", "KeyD"],
            SpecialAction::AltTab => &["AltLeft", "Tab"],
            SpecialAction::Win => &["MetaLeft"],
            SpecialAction::PrintScreen => &["PrintScreen"],
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn pause_and_numlock_and_all_win32_scancodes_are_distinct() {
        let pause = dom_code_to_win32("Pause").expect("Pause Win32 mapping");
        let numlock = dom_code_to_win32("NumLock").expect("NumLock Win32 mapping");
        let ctrl_l = dom_code_to_win32("ControlLeft").expect("ControlLeft Win32 mapping");
        let ctrl_r = dom_code_to_win32("ControlRight").expect("ControlRight Win32 mapping");

        assert_eq!(
            pause,
            WinKeyMapping {
                scan: 0xe11d,
                extended: false
            }
        );
        assert_eq!(
            numlock,
            WinKeyMapping {
                scan: 0x45,
                extended: true
            }
        );
        assert_ne!(pause.scan, numlock.scan);
        assert_ne!(pause, numlock);
        assert_ne!(pause, ctrl_l);
        assert_ne!(pause, ctrl_r);

        let mut seen = HashSet::new();
        for row in KEY_TABLE {
            if let Some(m) = dom_code_to_win32(row.code) {
                assert!(
                    seen.insert((m.scan, m.extended)),
                    "duplicate Win32 mapping {:?} for {}",
                    m,
                    row.code
                );
            }
        }
    }

    #[test]
    fn segment_text_coalesces_crlf_handles_tab_and_strips_control_chars() {
        let segs = segment_text("hello\r\nworld\rnext\n\tindented\x00\x07\x1b\x7f!🚀");
        assert_eq!(
            segs,
            vec![
                TextSegment::Text("hello".to_string()),
                TextSegment::Key("Enter"),
                TextSegment::Text("world".to_string()),
                TextSegment::Key("Enter"),
                TextSegment::Text("next".to_string()),
                TextSegment::Key("Enter"),
                TextSegment::Key("Tab"),
                TextSegment::Text("indented!🚀".to_string()),
            ]
        );

        // Two consecutive CRLF pairs emit two Enter keys (never collapsed across pairs).
        assert_eq!(
            segment_text("\r\n\r\n"),
            vec![TextSegment::Key("Enter"), TextSegment::Key("Enter")]
        );
        // Only control characters yield empty segments.
        assert!(segment_text("\x00\x01\x1f\x7f").is_empty());
    }

    #[test]
    fn macos_special_action_chords_map_spotlight_lock_and_force_quit() {
        assert_eq!(
            special_action_chord(Platform::Macos, SpecialAction::Win),
            &["MetaLeft", "Space"]
        );
        assert_eq!(
            special_action_chord(Platform::Macos, SpecialAction::LockScreen),
            &["ControlLeft", "MetaLeft", "KeyQ"]
        );
        assert_eq!(
            special_action_chord(Platform::Macos, SpecialAction::CtrlAltDel),
            &["MetaLeft", "AltLeft", "Escape"]
        );
        assert_eq!(
            special_action_chord(Platform::Macos, SpecialAction::TaskManager),
            &["MetaLeft", "AltLeft", "Escape"]
        );
        assert_eq!(
            special_action_chord(Platform::Windows, SpecialAction::Win),
            &["MetaLeft"]
        );
    }

    #[test]
    fn encode_ascii_vk_chord_covers_all_printable_ascii_and_rejects_non_ascii() {
        for byte in 0x20u8..=0x7Eu8 {
            let ch = byte as char;
            let chord = encode_ascii_vk_chord(ch)
                .unwrap_or_else(|| panic!("printable ASCII {ch:?} (0x{byte:02x}) must map"));
            assert_ne!(chord.vk, 0);
            assert_ne!(chord.scan, 0);
        }
        assert!(encode_ascii_vk_chord('\n').is_none());
        assert!(encode_ascii_vk_chord('中').is_none());
        assert!(encode_ascii_vk_chord('🚀').is_none());
    }

    #[test]
    fn build_win32_text_strokes_encodes_ascii_passwords_as_vk_chords_and_chunks_safely() {
        let batches = build_win32_text_strokes_with(
            "Abc!@#123_+",
            64,
            WIN32_SHIFT_LEFT_SCAN,
            |ch| match encode_ascii_vk_chord(ch) {
                Some(c) => Win32CharEncoding::VkChord(c),
                None => Win32CharEncoding::Unicode,
            },
        );
        assert_eq!(batches.len(), 1);
        let strokes = &batches[0];
        assert!(
            !strokes
                .iter()
                .any(|s| matches!(s, Win32KeyStroke::Unicode { .. })),
            "printable ASCII password must NOT emit KEYEVENTF_UNICODE / VK_PACKET events"
        );
        // First char 'A' -> Shift down, A down, A up, Shift up
        assert_eq!(
            &strokes[..4],
            &[
                Win32KeyStroke::Vk {
                    vk: WIN32_VK_SHIFT,
                    scan: WIN32_SHIFT_LEFT_SCAN,
                    down: true,
                },
                Win32KeyStroke::Vk {
                    vk: b'A' as u16,
                    scan: 0x1e,
                    down: true,
                },
                Win32KeyStroke::Vk {
                    vk: b'A' as u16,
                    scan: 0x1e,
                    down: false,
                },
                Win32KeyStroke::Vk {
                    vk: WIN32_VK_SHIFT,
                    scan: WIN32_SHIFT_LEFT_SCAN,
                    down: false,
                },
            ]
        );
        // 'b' -> unshifted B down, B up
        assert_eq!(
            &strokes[4..6],
            &[
                Win32KeyStroke::Vk {
                    vk: b'B' as u16,
                    scan: 0x30,
                    down: true,
                },
                Win32KeyStroke::Vk {
                    vk: b'B' as u16,
                    scan: 0x30,
                    down: false,
                },
            ]
        );

        // Surrogate pair & batching check: 31 'a's (62) + '🚀' (4) + 40 'b's (80)
        let mut text = "a".repeat(31);
        text.push('🚀');
        text.push_str(&"b".repeat(40));
        let chunked = build_win32_text_strokes_with(&text, 64, WIN32_SHIFT_LEFT_SCAN, |ch| {
            match encode_ascii_vk_chord(ch) {
                Some(c) => Win32CharEncoding::VkChord(c),
                None => Win32CharEncoding::Unicode,
            }
        });
        assert_eq!(chunked.len(), 3);
        assert_eq!(chunked[0].len(), 62);
        assert_eq!(chunked[1].len(), 64);
        assert_eq!(
            &chunked[1][..4],
            &[
                Win32KeyStroke::Unicode {
                    unit: 0xd83d,
                    down: true
                },
                Win32KeyStroke::Unicode {
                    unit: 0xd83d,
                    down: false
                },
                Win32KeyStroke::Unicode {
                    unit: 0xde80,
                    down: true
                },
                Win32KeyStroke::Unicode {
                    unit: 0xde80,
                    down: false
                },
            ]
        );
        assert_eq!(chunked[2].len(), 20);
    }
}
