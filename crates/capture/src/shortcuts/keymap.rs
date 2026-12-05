//! Accelerator tokens to Carbon virtual key codes.
//!
//! Carbon's `kVK_ANSI_*` codes are not sequential (`A` is `0x00`, `Y` is
//! `0x10`, `1` is `0x12`, `0` is `0x1D`), so the mapping is a table, never
//! arithmetic on the character's alphabet position. The table lives in a
//! platform-neutral module so the whole mapping is unit-tested on any host.

use transly_core::Accelerator;

// Carbon event modifier masks (Events.h).
pub(crate) const K_CMD: u32 = 0x0100;
pub(crate) const K_SHIFT: u32 = 0x0200;
pub(crate) const K_OPTION: u32 = 0x0800;
pub(crate) const K_CONTROL: u32 = 0x1000;

const KVK_SPACE: u32 = 0x31;

/// The `kVK_ANSI_*` code for every supported key. Each row names the Carbon
/// constant it mirrors.
const KEY_CODES: [(char, u32); 36] = [
    ('A', 0x00), // kVK_ANSI_A
    ('S', 0x01), // kVK_ANSI_S
    ('D', 0x02), // kVK_ANSI_D
    ('F', 0x03), // kVK_ANSI_F
    ('H', 0x04), // kVK_ANSI_H
    ('G', 0x05), // kVK_ANSI_G
    ('Z', 0x06), // kVK_ANSI_Z
    ('X', 0x07), // kVK_ANSI_X
    ('C', 0x08), // kVK_ANSI_C
    ('V', 0x09), // kVK_ANSI_V
    ('B', 0x0B), // kVK_ANSI_B
    ('Q', 0x0C), // kVK_ANSI_Q
    ('W', 0x0D), // kVK_ANSI_W
    ('E', 0x0E), // kVK_ANSI_E
    ('R', 0x0F), // kVK_ANSI_R
    ('Y', 0x10), // kVK_ANSI_Y
    ('T', 0x11), // kVK_ANSI_T
    ('1', 0x12), // kVK_ANSI_1
    ('2', 0x13), // kVK_ANSI_2
    ('3', 0x14), // kVK_ANSI_3
    ('4', 0x15), // kVK_ANSI_4
    ('6', 0x16), // kVK_ANSI_6
    ('5', 0x17), // kVK_ANSI_5
    ('9', 0x19), // kVK_ANSI_9
    ('7', 0x1A), // kVK_ANSI_7
    ('8', 0x1C), // kVK_ANSI_8
    ('0', 0x1D), // kVK_ANSI_0
    ('O', 0x1F), // kVK_ANSI_O
    ('U', 0x20), // kVK_ANSI_U
    ('I', 0x22), // kVK_ANSI_I
    ('P', 0x23), // kVK_ANSI_P
    ('L', 0x25), // kVK_ANSI_L
    ('J', 0x26), // kVK_ANSI_J
    ('K', 0x28), // kVK_ANSI_K
    ('N', 0x2D), // kVK_ANSI_N
    ('M', 0x2E), // kVK_ANSI_M
];

/// Map a frozen accelerator to a Carbon key code and modifier mask. Only the
/// product surface (letter, digit or Space plus Cmd/Ctrl/Shift/Option) is
/// supported; media keys and function keys are never bound.
pub(crate) fn parse_accelerator(binding: &Accelerator) -> Option<(u32, u32)> {
    let mut modifiers = 0u32;
    let mut key: Option<u32> = None;
    for token in binding.as_str().split('+') {
        match token.trim() {
            "Cmd" | "Command" | "CmdOrCtrl" | "Meta" | "Super" => modifiers |= K_CMD,
            "Ctrl" | "Control" => modifiers |= K_CONTROL,
            "Shift" => modifiers |= K_SHIFT,
            "Alt" | "Option" => modifiers |= K_OPTION,
            other => {
                if key.is_some() {
                    return None;
                }
                key = key_code(other);
            }
        }
    }
    key.map(|code| (code, modifiers))
}

/// The `kVK_ANSI_*` code for one key token, if the token names a supported key.
fn key_code(token: &str) -> Option<u32> {
    if token.eq_ignore_ascii_case("space") {
        return Some(KVK_SPACE);
    }
    let mut chars = token.chars();
    let first = chars.next()?;
    if chars.next().is_some() {
        return None;
    }
    let upper = first.to_ascii_uppercase();
    KEY_CODES
        .iter()
        .find(|(key, _)| *key == upper)
        .map(|(_, code)| *code)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn accelerator(text: &str) -> Accelerator {
        Accelerator::try_from(text).expect("accelerator")
    }

    #[test]
    fn table_matches_the_carbon_constants_for_every_letter_and_digit() {
        let mut expected: [(char, u32); 36] = [
            ('A', 0x00),
            ('B', 0x0B),
            ('C', 0x08),
            ('D', 0x02),
            ('E', 0x0E),
            ('F', 0x03),
            ('G', 0x05),
            ('H', 0x04),
            ('I', 0x22),
            ('J', 0x26),
            ('K', 0x28),
            ('L', 0x25),
            ('M', 0x2E),
            ('N', 0x2D),
            ('O', 0x1F),
            ('P', 0x23),
            ('Q', 0x0C),
            ('R', 0x0F),
            ('S', 0x01),
            ('T', 0x11),
            ('U', 0x20),
            ('V', 0x09),
            ('W', 0x0D),
            ('X', 0x07),
            ('Y', 0x10),
            ('Z', 0x06),
            ('0', 0x1D),
            ('1', 0x12),
            ('2', 0x13),
            ('3', 0x14),
            ('4', 0x15),
            ('5', 0x17),
            ('6', 0x16),
            ('7', 0x1A),
            ('8', 0x1C),
            ('9', 0x19),
        ];
        let mut table = KEY_CODES;
        table.sort_unstable();
        expected.sort_unstable();
        assert_eq!(table, expected);

        // Every supported key resolves through the same table.
        for (key, code) in expected {
            assert_eq!(key_code(&key.to_string()), Some(code), "{key}");
            assert_eq!(key_code(&key.to_ascii_lowercase().to_string()), Some(code), "{key}");
        }
    }

    #[test]
    fn shipped_default_binds_y_not_the_sequential_neighbour() {
        // The default `CmdOrCtrl+Shift+Y` must be kVK_ANSI_Y (0x10). Sequential
        // arithmetic on 'A'..'Z' produced 0x18 (`=`).
        assert_eq!(
            parse_accelerator(&accelerator("CmdOrCtrl+Shift+Y")),
            Some((0x10, K_CMD | K_SHIFT))
        );
    }

    #[test]
    fn digits_use_their_carbon_codes() {
        assert_eq!(
            parse_accelerator(&accelerator("CmdOrCtrl+1")),
            Some((0x12, K_CMD))
        );
        assert_eq!(
            parse_accelerator(&accelerator("CmdOrCtrl+0")),
            Some((0x1D, K_CMD))
        );
        assert_eq!(
            parse_accelerator(&accelerator("Alt+Shift+9")),
            Some((0x19, K_OPTION | K_SHIFT))
        );
    }

    #[test]
    fn space_and_modifier_aliases_parse() {
        assert_eq!(
            parse_accelerator(&accelerator("Command+Option+Space")),
            Some((0x31, K_CMD | K_OPTION))
        );
        assert_eq!(
            parse_accelerator(&accelerator("Control+Shift+S")),
            Some((0x01, K_CONTROL | K_SHIFT))
        );
    }

    #[test]
    fn unsupported_tokens_are_refused() {
        assert_eq!(parse_accelerator(&accelerator("CmdOrCtrl+Shift")), None);
        assert_eq!(parse_accelerator(&accelerator("CmdOrCtrl+F4")), None);
        assert_eq!(parse_accelerator(&accelerator("CmdOrCtrl+Shift+Y+U")), None);
        assert_eq!(key_code(""), None);
        assert_eq!(key_code("ab"), None);
        assert_eq!(key_code("-"), None);
    }
}
