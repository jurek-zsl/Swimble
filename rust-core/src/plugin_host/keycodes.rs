//! macOS virtual keycodes (`kVK_*`, Carbon `Events.h`) → `MUMBLE_KC_*`.
//!
//! Mumble derives `onKeyEvent` codes from Qt key codes. Qt on macOS swaps
//! Command and Control by default (Command → `Qt::Key_Control`, Control →
//! `Qt::Key_Meta`), so this table maps **Command → `CONTROL`** and
//! **Control → `META`**, matching what Mumble for macOS reports. Keypad keys
//! report the same codes as their main-keyboard counterparts (Qt only adds a
//! modifier flag), and both Option keys map to `ALT` (Qt reports `Key_Alt`).
//! Keys without a Mumble code (Fn, F20, volume keys, JIS-specific keys, Help,
//! the ISO section key) map to `None` and are not delivered.
//!
//! Keyboard events are opt-in per plugin and come only from a focused-window
//! key monitor in Swift, never from a global tap.

use super::mumble_ffi::KeyCode as K;

/// macOS virtual keycodes (`kVK_*`).
#[allow(missing_docs)]
pub mod kvk {
    pub const ANSI_A: u16 = 0x00;
    pub const ANSI_S: u16 = 0x01;
    pub const ANSI_D: u16 = 0x02;
    pub const ANSI_F: u16 = 0x03;
    pub const ANSI_H: u16 = 0x04;
    pub const ANSI_G: u16 = 0x05;
    pub const ANSI_Z: u16 = 0x06;
    pub const ANSI_X: u16 = 0x07;
    pub const ANSI_C: u16 = 0x08;
    pub const ANSI_V: u16 = 0x09;
    pub const ISO_SECTION: u16 = 0x0A;
    pub const ANSI_B: u16 = 0x0B;
    pub const ANSI_Q: u16 = 0x0C;
    pub const ANSI_W: u16 = 0x0D;
    pub const ANSI_E: u16 = 0x0E;
    pub const ANSI_R: u16 = 0x0F;
    pub const ANSI_Y: u16 = 0x10;
    pub const ANSI_T: u16 = 0x11;
    pub const ANSI_1: u16 = 0x12;
    pub const ANSI_2: u16 = 0x13;
    pub const ANSI_3: u16 = 0x14;
    pub const ANSI_4: u16 = 0x15;
    pub const ANSI_6: u16 = 0x16;
    pub const ANSI_5: u16 = 0x17;
    pub const ANSI_EQUAL: u16 = 0x18;
    pub const ANSI_9: u16 = 0x19;
    pub const ANSI_7: u16 = 0x1A;
    pub const ANSI_MINUS: u16 = 0x1B;
    pub const ANSI_8: u16 = 0x1C;
    pub const ANSI_0: u16 = 0x1D;
    pub const ANSI_RIGHT_BRACKET: u16 = 0x1E;
    pub const ANSI_O: u16 = 0x1F;
    pub const ANSI_U: u16 = 0x20;
    pub const ANSI_LEFT_BRACKET: u16 = 0x21;
    pub const ANSI_I: u16 = 0x22;
    pub const ANSI_P: u16 = 0x23;
    pub const RETURN: u16 = 0x24;
    pub const ANSI_L: u16 = 0x25;
    pub const ANSI_J: u16 = 0x26;
    pub const ANSI_QUOTE: u16 = 0x27;
    pub const ANSI_K: u16 = 0x28;
    pub const ANSI_SEMICOLON: u16 = 0x29;
    pub const ANSI_BACKSLASH: u16 = 0x2A;
    pub const ANSI_COMMA: u16 = 0x2B;
    pub const ANSI_SLASH: u16 = 0x2C;
    pub const ANSI_N: u16 = 0x2D;
    pub const ANSI_M: u16 = 0x2E;
    pub const ANSI_PERIOD: u16 = 0x2F;
    pub const TAB: u16 = 0x30;
    pub const SPACE: u16 = 0x31;
    pub const ANSI_GRAVE: u16 = 0x32;
    pub const DELETE: u16 = 0x33;
    pub const ESCAPE: u16 = 0x35;
    pub const RIGHT_COMMAND: u16 = 0x36;
    pub const COMMAND: u16 = 0x37;
    pub const SHIFT: u16 = 0x38;
    pub const CAPS_LOCK: u16 = 0x39;
    pub const OPTION: u16 = 0x3A;
    pub const CONTROL: u16 = 0x3B;
    pub const RIGHT_SHIFT: u16 = 0x3C;
    pub const RIGHT_OPTION: u16 = 0x3D;
    pub const RIGHT_CONTROL: u16 = 0x3E;
    pub const FUNCTION: u16 = 0x3F;
    pub const F17: u16 = 0x40;
    pub const ANSI_KEYPAD_DECIMAL: u16 = 0x41;
    pub const ANSI_KEYPAD_MULTIPLY: u16 = 0x43;
    pub const ANSI_KEYPAD_PLUS: u16 = 0x45;
    pub const ANSI_KEYPAD_CLEAR: u16 = 0x47;
    pub const VOLUME_UP: u16 = 0x48;
    pub const VOLUME_DOWN: u16 = 0x49;
    pub const MUTE: u16 = 0x4A;
    pub const ANSI_KEYPAD_DIVIDE: u16 = 0x4B;
    pub const ANSI_KEYPAD_ENTER: u16 = 0x4C;
    pub const ANSI_KEYPAD_MINUS: u16 = 0x4E;
    pub const F18: u16 = 0x4F;
    pub const F19: u16 = 0x50;
    pub const ANSI_KEYPAD_EQUALS: u16 = 0x51;
    pub const ANSI_KEYPAD_0: u16 = 0x52;
    pub const ANSI_KEYPAD_1: u16 = 0x53;
    pub const ANSI_KEYPAD_2: u16 = 0x54;
    pub const ANSI_KEYPAD_3: u16 = 0x55;
    pub const ANSI_KEYPAD_4: u16 = 0x56;
    pub const ANSI_KEYPAD_5: u16 = 0x57;
    pub const ANSI_KEYPAD_6: u16 = 0x58;
    pub const ANSI_KEYPAD_7: u16 = 0x59;
    pub const F20: u16 = 0x5A;
    pub const ANSI_KEYPAD_8: u16 = 0x5B;
    pub const ANSI_KEYPAD_9: u16 = 0x5C;
    pub const JIS_YEN: u16 = 0x5D;
    pub const JIS_UNDERSCORE: u16 = 0x5E;
    pub const JIS_KEYPAD_COMMA: u16 = 0x5F;
    pub const F5: u16 = 0x60;
    pub const F6: u16 = 0x61;
    pub const F7: u16 = 0x62;
    pub const F3: u16 = 0x63;
    pub const F8: u16 = 0x64;
    pub const F9: u16 = 0x65;
    pub const JIS_EISU: u16 = 0x66;
    pub const F11: u16 = 0x67;
    pub const JIS_KANA: u16 = 0x68;
    pub const F13: u16 = 0x69;
    pub const F16: u16 = 0x6A;
    pub const F14: u16 = 0x6B;
    pub const F10: u16 = 0x6D;
    pub const CONTEXTUAL_MENU: u16 = 0x6E;
    pub const F12: u16 = 0x6F;
    pub const F15: u16 = 0x71;
    pub const HELP: u16 = 0x72;
    pub const HOME: u16 = 0x73;
    pub const PAGE_UP: u16 = 0x74;
    pub const FORWARD_DELETE: u16 = 0x75;
    pub const F4: u16 = 0x76;
    pub const END: u16 = 0x77;
    pub const F2: u16 = 0x78;
    pub const PAGE_DOWN: u16 = 0x79;
    pub const F1: u16 = 0x7A;
    pub const LEFT_ARROW: u16 = 0x7B;
    pub const RIGHT_ARROW: u16 = 0x7C;
    pub const DOWN_ARROW: u16 = 0x7D;
    pub const UP_ARROW: u16 = 0x7E;
}

/// The complete mapping table `(kVK, MUMBLE_KC_*)`.
pub const KVK_TO_MUMBLE: &[(u16, i32)] = {
    use kvk::*;
    &[
        (ANSI_A, K::A),
        (ANSI_B, K::B),
        (ANSI_C, K::C),
        (ANSI_D, K::D),
        (ANSI_E, K::E),
        (ANSI_F, K::F),
        (ANSI_G, K::G),
        (ANSI_H, K::H),
        (ANSI_I, K::I),
        (ANSI_J, K::J),
        (ANSI_K, K::K),
        (ANSI_L, K::L),
        (ANSI_M, K::M),
        (ANSI_N, K::N),
        (ANSI_O, K::O),
        (ANSI_P, K::P),
        (ANSI_Q, K::Q),
        (ANSI_R, K::R),
        (ANSI_S, K::S),
        (ANSI_T, K::T),
        (ANSI_U, K::U),
        (ANSI_V, K::V),
        (ANSI_W, K::W),
        (ANSI_X, K::X),
        (ANSI_Y, K::Y),
        (ANSI_Z, K::Z),
        (ANSI_0, K::KC_0),
        (ANSI_1, K::KC_1),
        (ANSI_2, K::KC_2),
        (ANSI_3, K::KC_3),
        (ANSI_4, K::KC_4),
        (ANSI_5, K::KC_5),
        (ANSI_6, K::KC_6),
        (ANSI_7, K::KC_7),
        (ANSI_8, K::KC_8),
        (ANSI_9, K::KC_9),
        (ANSI_EQUAL, K::EQUALS),
        (ANSI_MINUS, K::MINUS),
        (ANSI_RIGHT_BRACKET, K::CLOSE_BRACKET),
        (ANSI_LEFT_BRACKET, K::OPEN_BRACKET),
        (ANSI_QUOTE, K::SINGLE_QUOTE),
        (ANSI_SEMICOLON, K::SEMICOLON),
        (ANSI_BACKSLASH, K::BACKSLASH),
        (ANSI_COMMA, K::COMMA),
        (ANSI_SLASH, K::SLASH),
        (ANSI_PERIOD, K::PERIOD),
        (ANSI_GRAVE, K::GRAVE_AKCENT),
        (RETURN, K::ENTER),
        (TAB, K::TAB),
        (SPACE, K::SPACE),
        (DELETE, K::BACKSPACE),
        (FORWARD_DELETE, K::DELETE),
        (ESCAPE, K::ESCAPE),
        (COMMAND, K::CONTROL),
        (RIGHT_COMMAND, K::CONTROL),
        (CONTROL, K::META),
        (RIGHT_CONTROL, K::META),
        (SHIFT, K::SHIFT),
        (RIGHT_SHIFT, K::SHIFT),
        (OPTION, K::ALT),
        (RIGHT_OPTION, K::ALT),
        (CAPS_LOCK, K::CAPSLOCK),
        (ANSI_KEYPAD_DECIMAL, K::PERIOD),
        (ANSI_KEYPAD_MULTIPLY, K::ASTERISK),
        (ANSI_KEYPAD_PLUS, K::PLUS),
        (ANSI_KEYPAD_MINUS, K::MINUS),
        (ANSI_KEYPAD_DIVIDE, K::SLASH),
        (ANSI_KEYPAD_EQUALS, K::EQUALS),
        (ANSI_KEYPAD_ENTER, K::ENTER),
        (ANSI_KEYPAD_CLEAR, K::NUMLOCK),
        (ANSI_KEYPAD_0, K::KC_0),
        (ANSI_KEYPAD_1, K::KC_1),
        (ANSI_KEYPAD_2, K::KC_2),
        (ANSI_KEYPAD_3, K::KC_3),
        (ANSI_KEYPAD_4, K::KC_4),
        (ANSI_KEYPAD_5, K::KC_5),
        (ANSI_KEYPAD_6, K::KC_6),
        (ANSI_KEYPAD_7, K::KC_7),
        (ANSI_KEYPAD_8, K::KC_8),
        (ANSI_KEYPAD_9, K::KC_9),
        (HOME, K::HOME),
        (END, K::END),
        (PAGE_UP, K::PAGE_UP),
        (PAGE_DOWN, K::PAGE_DOWN),
        (LEFT_ARROW, K::LEFT),
        (RIGHT_ARROW, K::RIGHT),
        (UP_ARROW, K::UP),
        (DOWN_ARROW, K::DOWN),
        (F1, K::F1),
        (F2, K::F2),
        (F3, K::F3),
        (F4, K::F4),
        (F5, K::F5),
        (F6, K::F6),
        (F7, K::F7),
        (F8, K::F8),
        (F9, K::F9),
        (F10, K::F10),
        (F11, K::F11),
        (F12, K::F12),
        (F13, K::F13),
        (F14, K::F14),
        (F15, K::F15),
        (F16, K::F16),
        (F17, K::F17),
        (F18, K::F18),
        (F19, K::F19),
    ]
};

/// Map a macOS virtual keycode to a `MUMBLE_KC_*` value.
pub fn mumble_keycode_for_kvk(kvk: u16) -> Option<u32> {
    // 128-entry direct lookup built at compile time.
    const TABLE: [i32; 128] = {
        let mut t = [K::INVALID; 128];
        let mut i = 0;
        while i < KVK_TO_MUMBLE.len() {
            let (k, m) = KVK_TO_MUMBLE[i];
            t[k as usize] = m;
            i += 1;
        }
        t
    };
    TABLE
        .get(kvk as usize)
        .copied()
        .filter(|&c| c != K::INVALID)
        .map(|c| c as u32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn letters_digits_and_specials() {
        assert_eq!(mumble_keycode_for_kvk(kvk::ANSI_A), Some('A' as u32));
        assert_eq!(mumble_keycode_for_kvk(kvk::ANSI_Z), Some('Z' as u32));
        assert_eq!(mumble_keycode_for_kvk(kvk::ANSI_5), Some('5' as u32));
        assert_eq!(mumble_keycode_for_kvk(kvk::ANSI_KEYPAD_5), Some('5' as u32));
        assert_eq!(mumble_keycode_for_kvk(kvk::RETURN), Some(K::ENTER as u32));
        assert_eq!(
            mumble_keycode_for_kvk(kvk::ANSI_KEYPAD_ENTER),
            Some(K::ENTER as u32)
        );
        assert_eq!(
            mumble_keycode_for_kvk(kvk::DELETE),
            Some(K::BACKSPACE as u32)
        );
        assert_eq!(
            mumble_keycode_for_kvk(kvk::FORWARD_DELETE),
            Some(K::DELETE as u32)
        );
        assert_eq!(mumble_keycode_for_kvk(kvk::F19), Some(K::F19 as u32));
        assert_eq!(mumble_keycode_for_kvk(kvk::ANSI_GRAVE), Some('`' as u32));
    }

    #[test]
    fn qt_style_modifier_swap() {
        assert_eq!(
            mumble_keycode_for_kvk(kvk::COMMAND),
            Some(K::CONTROL as u32)
        );
        assert_eq!(mumble_keycode_for_kvk(kvk::CONTROL), Some(K::META as u32));
        assert_eq!(
            mumble_keycode_for_kvk(kvk::RIGHT_OPTION),
            Some(K::ALT as u32)
        );
    }

    #[test]
    fn unmapped_keys() {
        for k in [
            kvk::FUNCTION,
            kvk::F20,
            kvk::VOLUME_UP,
            kvk::HELP,
            kvk::JIS_KANA,
            kvk::ISO_SECTION,
            0x34,
            200,
        ] {
            assert_eq!(mumble_keycode_for_kvk(k), None, "kvk {k:#x}");
        }
    }

    #[test]
    fn table_has_unique_sources_and_covers_all_letters_and_f_keys() {
        let mut seen = HashSet::new();
        for (k, _) in KVK_TO_MUMBLE {
            assert!(seen.insert(*k), "duplicate kVK {k:#x}");
            assert!(*k < 128);
        }
        let targets: HashSet<i32> = KVK_TO_MUMBLE.iter().map(|(_, m)| *m).collect();
        for c in b'A'..=b'Z' {
            assert!(targets.contains(&(c as i32)));
        }
        for f in K::F1..=K::F19 {
            assert!(targets.contains(&f));
        }
    }
}
