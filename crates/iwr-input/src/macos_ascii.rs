/// Maps a printable US-ANSI ASCII character (`0x20..=0x7E`) to `(CGKeyCode, needs_shift)`.
pub(crate) const fn ascii_to_macos_key(ch: char) -> Option<(u16, bool)> {
    match ch {
        ' ' => Some((0x31, false)),
        '!' => Some((0x12, true)),
        '"' => Some((0x27, true)),
        '#' => Some((0x14, true)),
        '$' => Some((0x15, true)),
        '%' => Some((0x17, true)),
        '&' => Some((0x1a, true)),
        '\'' => Some((0x27, false)),
        '(' => Some((0x19, true)),
        ')' => Some((0x1d, true)),
        '*' => Some((0x1c, true)),
        '+' => Some((0x18, true)),
        ',' => Some((0x2b, false)),
        '-' => Some((0x1b, false)),
        '.' => Some((0x2f, false)),
        '/' => Some((0x2c, false)),
        '0' => Some((0x1d, false)),
        '1' => Some((0x12, false)),
        '2' => Some((0x13, false)),
        '3' => Some((0x14, false)),
        '4' => Some((0x15, false)),
        '5' => Some((0x17, false)),
        '6' => Some((0x16, false)),
        '7' => Some((0x1a, false)),
        '8' => Some((0x1c, false)),
        '9' => Some((0x19, false)),
        ':' => Some((0x29, true)),
        ';' => Some((0x29, false)),
        '<' => Some((0x2b, true)),
        '=' => Some((0x18, false)),
        '>' => Some((0x2f, true)),
        '?' => Some((0x2c, true)),
        '@' => Some((0x13, true)),
        'A' => Some((0x00, true)),
        'B' => Some((0x0b, true)),
        'C' => Some((0x08, true)),
        'D' => Some((0x02, true)),
        'E' => Some((0x0e, true)),
        'F' => Some((0x03, true)),
        'G' => Some((0x05, true)),
        'H' => Some((0x04, true)),
        'I' => Some((0x22, true)),
        'J' => Some((0x26, true)),
        'K' => Some((0x28, true)),
        'L' => Some((0x25, true)),
        'M' => Some((0x2e, true)),
        'N' => Some((0x2d, true)),
        'O' => Some((0x1f, true)),
        'P' => Some((0x23, true)),
        'Q' => Some((0x0c, true)),
        'R' => Some((0x0f, true)),
        'S' => Some((0x01, true)),
        'T' => Some((0x11, true)),
        'U' => Some((0x20, true)),
        'V' => Some((0x09, true)),
        'W' => Some((0x0d, true)),
        'X' => Some((0x07, true)),
        'Y' => Some((0x10, true)),
        'Z' => Some((0x06, true)),
        '[' => Some((0x21, false)),
        '\\' => Some((0x2a, false)),
        ']' => Some((0x1e, false)),
        '^' => Some((0x16, true)),
        '_' => Some((0x1b, true)),
        '`' => Some((0x32, false)),
        'a' => Some((0x00, false)),
        'b' => Some((0x0b, false)),
        'c' => Some((0x08, false)),
        'd' => Some((0x02, false)),
        'e' => Some((0x0e, false)),
        'f' => Some((0x03, false)),
        'g' => Some((0x05, false)),
        'h' => Some((0x04, false)),
        'i' => Some((0x22, false)),
        'j' => Some((0x26, false)),
        'k' => Some((0x28, false)),
        'l' => Some((0x25, false)),
        'm' => Some((0x2e, false)),
        'n' => Some((0x2d, false)),
        'o' => Some((0x1f, false)),
        'p' => Some((0x23, false)),
        'q' => Some((0x0c, false)),
        'r' => Some((0x0f, false)),
        's' => Some((0x01, false)),
        't' => Some((0x11, false)),
        'u' => Some((0x20, false)),
        'v' => Some((0x09, false)),
        'w' => Some((0x0d, false)),
        'x' => Some((0x07, false)),
        'y' => Some((0x10, false)),
        'z' => Some((0x06, false)),
        '{' => Some((0x21, true)),
        '|' => Some((0x2a, true)),
        '}' => Some((0x1e, true)),
        '~' => Some((0x32, true)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::ascii_to_macos_key;
    use crate::keymap::dom_code_to_macos;

    #[test]
    fn covers_all_printable_ascii_and_rejects_control_and_non_ascii() {
        for byte in 0x20u8..=0x7Eu8 {
            let ch = char::from(byte);
            assert!(
                ascii_to_macos_key(ch).is_some(),
                "missing macOS key mapping for printable ASCII {ch:?} (0x{byte:02x})"
            );
        }

        for byte in (0x00u8..0x20u8).chain(std::iter::once(0x7Fu8)) {
            assert_eq!(ascii_to_macos_key(char::from(byte)), None);
        }
        for non_ascii in ['é', '中', '🚀'] {
            assert_eq!(ascii_to_macos_key(non_ascii), None);
        }
    }

    #[test]
    fn matches_us_ansi_dom_keycodes_and_shift_pairs_for_letters_digits_and_symbols() {
        for b in b'a'..=b'z' {
            let lower = char::from(b);
            let upper = lower.to_ascii_uppercase();
            let dom_code = format!("Key{upper}");
            let expected_vk = dom_code_to_macos(&dom_code).expect("DOM letter code");
            assert_eq!(ascii_to_macos_key(lower), Some((expected_vk, false)));
            assert_eq!(ascii_to_macos_key(upper), Some((expected_vk, true)));
        }

        for b in b'0'..=b'9' {
            let ch = char::from(b);
            let dom_code = format!("Digit{ch}");
            let expected_vk = dom_code_to_macos(&dom_code).expect("DOM digit code");
            assert_eq!(ascii_to_macos_key(ch), Some((expected_vk, false)));
        }

        assert_eq!(
            ascii_to_macos_key(' '),
            Some((dom_code_to_macos("Space").expect("Space"), false))
        );

        let symbol_cases: &[(char, &str, bool)] = &[
            ('`', "Backquote", false),
            ('~', "Backquote", true),
            ('!', "Digit1", true),
            ('@', "Digit2", true),
            ('#', "Digit3", true),
            ('$', "Digit4", true),
            ('%', "Digit5", true),
            ('^', "Digit6", true),
            ('&', "Digit7", true),
            ('*', "Digit8", true),
            ('(', "Digit9", true),
            (')', "Digit0", true),
            ('-', "Minus", false),
            ('_', "Minus", true),
            ('=', "Equal", false),
            ('+', "Equal", true),
            ('[', "BracketLeft", false),
            ('{', "BracketLeft", true),
            (']', "BracketRight", false),
            ('}', "BracketRight", true),
            ('\\', "Backslash", false),
            ('|', "Backslash", true),
            (';', "Semicolon", false),
            (':', "Semicolon", true),
            ('\'', "Quote", false),
            ('"', "Quote", true),
            (',', "Comma", false),
            ('<', "Comma", true),
            ('.', "Period", false),
            ('>', "Period", true),
            ('/', "Slash", false),
            ('?', "Slash", true),
        ];
        assert_eq!(symbol_cases.len(), 32);
        for &(ch, dom_code, needs_shift) in symbol_cases {
            let expected_vk = dom_code_to_macos(dom_code).expect("DOM symbol code");
            assert_eq!(
                ascii_to_macos_key(ch),
                Some((expected_vk, needs_shift)),
                "mismatch for symbol {ch:?}"
            );
        }
    }
}
