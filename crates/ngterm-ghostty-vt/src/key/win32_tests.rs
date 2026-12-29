//! The win32-input-mode vectors of Ghostty's `src/input/key_encode.zig` (MIT, Copyright Mitchell Hashimoto) at
//! `LIBGHOSTTY_VT_REV`, through the wrapper. A test has the name of its Zig test.

use super::*;

const N: KeyMods = KeyMods::empty();
const S: KeyMods = KeyMods::SHIFT;
const C: KeyMods = KeyMods::CTRL;
const A: KeyMods = KeyMods::ALT;
const W: KeyMods = KeyMods::SUPER;
const CAPS: KeyMods = KeyMods::CAPS_LOCK;
const NUM: KeyMods = KeyMods::NUM_LOCK;
const SR: KeyMods = KeyMods::SHIFT_RIGHT;
const CR: KeyMods = KeyMods::CTRL_RIGHT;
const AR: KeyMods = KeyMods::ALT_RIGHT;
const UP: KeyAction = KeyAction::Release;
const DOWN: KeyAction = KeyAction::Press;
const NO_KEY: Win32Key = win(0, 0, false, None);

const fn win(virtual_key: u8, scan_code: u8, extended: bool, character: Option<u16>) -> Win32Key {
    Win32Key {
        virtual_key,
        scan_code,
        extended,
        character,
    }
}

type Case = (
    KeyAction,
    ffi::GhosttyKey,
    KeyMods,
    KeyMods,
    &'static str,
    Option<char>,
    Win32Key,
    &'static str,
);

fn check(cases: &[Case]) {
    let mut terminal = Terminal::new(80, 24).unwrap();
    let mut encoder = KeyEncoder::new().unwrap();
    let options = KeyOptions {
        option_as_alt: true,
        win32_input: true,
    };
    for &(action, key, mods, consumed_mods, text, unshifted, win32, expected) in cases {
        let event = KeyEvent {
            action,
            key: Key(key),
            mods,
            consumed_mods,
            composing: false,
            text,
            unshifted,
            win32,
        };
        let bytes = encoder.encode_with_options(&mut terminal, &event, options).unwrap();
        assert_eq!(String::from_utf8_lossy(&bytes), expected, "{event:?}");
    }
}

#[test]
#[rustfmt::skip]
fn letters_with_modifiers() {
    check(&[
        (DOWN, ffi::GHOSTTY_KEY_A, N, N, "a", Some('a'), NO_KEY, "\x1b[65;30;97;1;0;1_"),
        (UP, ffi::GHOSTTY_KEY_A, N, N, "", Some('a'), NO_KEY, "\x1b[65;30;97;0;0;1_"),
        (DOWN, ffi::GHOSTTY_KEY_Z, N, N, "z", Some('z'), NO_KEY, "\x1b[90;44;122;1;0;1_"),
        (DOWN, ffi::GHOSTTY_KEY_A, S, S, "A", Some('a'), NO_KEY, "\x1b[65;30;65;1;16;1_"),
        (UP, ffi::GHOSTTY_KEY_A, S, N, "", Some('a'), NO_KEY, "\x1b[65;30;65;0;16;1_"),
        (DOWN, ffi::GHOSTTY_KEY_A, C, N, "", Some('a'), NO_KEY, "\x1b[65;30;1;1;8;1_"),
        (DOWN, ffi::GHOSTTY_KEY_A, C, N, "\x01", Some('a'), NO_KEY, "\x1b[65;30;1;1;8;1_"),
        (UP, ffi::GHOSTTY_KEY_A, C, N, "", Some('a'), NO_KEY, "\x1b[65;30;1;0;8;1_"),
        (DOWN, ffi::GHOSTTY_KEY_A, C.union(S), N, "", Some('a'), NO_KEY, "\x1b[65;30;1;1;24;1_"),
        (DOWN, ffi::GHOSTTY_KEY_A, C.union(CR), N, "", Some('a'), NO_KEY, "\x1b[65;30;1;1;4;1_"),
        (DOWN, ffi::GHOSTTY_KEY_A, A, N, "a", Some('a'), NO_KEY, "\x1b[65;30;97;1;2;1_"),
        (UP, ffi::GHOSTTY_KEY_A, A, N, "", Some('a'), NO_KEY, "\x1b[65;30;0;0;2;1_"),
        (DOWN, ffi::GHOSTTY_KEY_A, A.union(S), S, "A", Some('a'), NO_KEY, "\x1b[65;30;65;1;18;1_"),
        (UP, ffi::GHOSTTY_KEY_A, A.union(S), N, "", Some('a'), NO_KEY, "\x1b[65;30;0;0;18;1_"),
        (DOWN, ffi::GHOSTTY_KEY_A, A.union(AR), N, "a", Some('a'), NO_KEY, "\x1b[65;30;97;1;1;1_"),
        (UP, ffi::GHOSTTY_KEY_A, A.union(AR), N, "", Some('a'), NO_KEY, "\x1b[65;30;0;0;1;1_"),
        (DOWN, ffi::GHOSTTY_KEY_A, C.union(A), N, "", Some('a'), NO_KEY, "\x1b[65;30;0;1;10;1_"),
        (UP, ffi::GHOSTTY_KEY_A, C.union(A), N, "", Some('a'), NO_KEY, "\x1b[65;30;0;0;10;1_"),
        (DOWN, ffi::GHOSTTY_KEY_A, CAPS, N, "A", Some('a'), NO_KEY, "\x1b[65;30;65;1;128;1_"),
        (UP, ffi::GHOSTTY_KEY_A, CAPS, N, "", Some('a'), NO_KEY, "\x1b[65;30;65;0;128;1_"),
        (DOWN, ffi::GHOSTTY_KEY_A, CAPS.union(S), S, "a", Some('a'), NO_KEY, "\x1b[65;30;97;1;144;1_"),
        (UP, ffi::GHOSTTY_KEY_A, CAPS.union(S), N, "", Some('a'), NO_KEY, "\x1b[65;30;97;0;144;1_"),
        (DOWN, ffi::GHOSTTY_KEY_A, NUM, N, "a", Some('a'), NO_KEY, "\x1b[65;30;97;1;32;1_"),
    ]);
}

#[test]
#[rustfmt::skip]
fn digits_and_punctuation() {
    check(&[
        (DOWN, ffi::GHOSTTY_KEY_DIGIT_1, N, N, "1", Some('1'), NO_KEY, "\x1b[49;2;49;1;0;1_"),
        (DOWN, ffi::GHOSTTY_KEY_DIGIT_1, S, S, "!", Some('1'), NO_KEY, "\x1b[49;2;33;1;16;1_"),
        (UP, ffi::GHOSTTY_KEY_DIGIT_1, S, N, "", Some('1'), NO_KEY, "\x1b[49;2;33;0;16;1_"),
        (DOWN, ffi::GHOSTTY_KEY_DIGIT_1, CAPS, N, "1", Some('1'), NO_KEY, "\x1b[49;2;49;1;128;1_"),
        (DOWN, ffi::GHOSTTY_KEY_DIGIT_1, C, N, "", Some('1'), NO_KEY, "\x1b[49;2;0;1;8;1_"),
        (DOWN, ffi::GHOSTTY_KEY_DIGIT_1, A, N, "1", Some('1'), NO_KEY, "\x1b[49;2;49;1;2;1_"),
        (UP, ffi::GHOSTTY_KEY_DIGIT_1, A, N, "", Some('1'), NO_KEY, "\x1b[49;2;0;0;2;1_"),
        (DOWN, ffi::GHOSTTY_KEY_DIGIT_2, C, N, "", Some('2'), NO_KEY, "\x1b[50;3;0;1;8;1_"),
        (DOWN, ffi::GHOSTTY_KEY_DIGIT_2, C.union(S), N, "", Some('2'), NO_KEY, "\x1b[50;3;0;1;24;1_"),
        (DOWN, ffi::GHOSTTY_KEY_DIGIT_6, C.union(S), N, "", Some('6'), NO_KEY, "\x1b[54;7;30;1;24;1_"),
        (DOWN, ffi::GHOSTTY_KEY_MINUS, N, N, "-", Some('-'), NO_KEY, "\x1b[189;12;45;1;0;1_"),
        (DOWN, ffi::GHOSTTY_KEY_MINUS, C, N, "", Some('-'), NO_KEY, "\x1b[189;12;0;1;8;1_"),
        (DOWN, ffi::GHOSTTY_KEY_MINUS, C.union(S), N, "", Some('-'), NO_KEY, "\x1b[189;12;31;1;24;1_"),
        (DOWN, ffi::GHOSTTY_KEY_BRACKET_LEFT, N, N, "[", Some('['), NO_KEY, "\x1b[219;26;91;1;0;1_"),
        (DOWN, ffi::GHOSTTY_KEY_BRACKET_LEFT, C, N, "", Some('['), NO_KEY, "\x1b[219;26;27;1;8;1_"),
        (DOWN, ffi::GHOSTTY_KEY_BRACKET_LEFT, A, N, "[", Some('['), NO_KEY, "\x1b[219;26;91;1;2;1_"),
        (DOWN, ffi::GHOSTTY_KEY_BACKSLASH, C, N, "", Some('\\'), NO_KEY, "\x1b[220;43;28;1;8;1_"),
        (DOWN, ffi::GHOSTTY_KEY_BRACKET_RIGHT, C, N, "", Some(']'), NO_KEY, "\x1b[221;27;29;1;8;1_"),
        (DOWN, ffi::GHOSTTY_KEY_QUOTE, N, N, "'", Some('\''), NO_KEY, "\x1b[222;40;39;1;0;1_"),
        (DOWN, ffi::GHOSTTY_KEY_QUOTE, S, S, "\"", Some('\''), NO_KEY, "\x1b[222;40;34;1;16;1_"),
        (DOWN, ffi::GHOSTTY_KEY_BACKQUOTE, N, N, "`", Some('`'), NO_KEY, "\x1b[192;41;96;1;0;1_"),
        (DOWN, ffi::GHOSTTY_KEY_SEMICOLON, N, N, ";", Some(';'), NO_KEY, "\x1b[186;39;59;1;0;1_"),
        (DOWN, ffi::GHOSTTY_KEY_SLASH, N, N, "/", Some('/'), NO_KEY, "\x1b[191;53;47;1;0;1_"),
        (DOWN, ffi::GHOSTTY_KEY_COMMA, N, N, ",", Some(','), NO_KEY, "\x1b[188;51;44;1;0;1_"),
        (DOWN, ffi::GHOSTTY_KEY_PERIOD, N, N, ".", Some('.'), NO_KEY, "\x1b[190;52;46;1;0;1_"),
        (DOWN, ffi::GHOSTTY_KEY_EQUAL, N, N, "=", Some('='), NO_KEY, "\x1b[187;13;61;1;0;1_"),
        (DOWN, ffi::GHOSTTY_KEY_INTL_BACKSLASH, N, N, "\\", Some('\\'), NO_KEY, "\x1b[226;86;92;1;0;1_"),
    ]);
}

#[test]
#[rustfmt::skip]
fn enter_tab_escape_backspace_and_space() {
    check(&[
        (DOWN, ffi::GHOSTTY_KEY_ENTER, N, N, "\r", None, NO_KEY, "\x1b[13;28;13;1;0;1_"),
        (UP, ffi::GHOSTTY_KEY_ENTER, N, N, "", None, NO_KEY, "\x1b[13;28;13;0;0;1_"),
        (DOWN, ffi::GHOSTTY_KEY_ENTER, C, N, "", None, NO_KEY, "\x1b[13;28;10;1;8;1_"),
        (DOWN, ffi::GHOSTTY_KEY_ENTER, C.union(CR), N, "", None, NO_KEY, "\x1b[13;28;10;1;4;1_"),
        (DOWN, ffi::GHOSTTY_KEY_ENTER, S, N, "", None, NO_KEY, "\x1b[13;28;13;1;16;1_"),
        (DOWN, ffi::GHOSTTY_KEY_ENTER, C.union(S), N, "", None, NO_KEY, "\x1b[13;28;0;1;24;1_"),
        (DOWN, ffi::GHOSTTY_KEY_ENTER, C.union(A), N, "", None, NO_KEY, "\x1b[13;28;0;1;10;1_"),
        (DOWN, ffi::GHOSTTY_KEY_ENTER, C.union(A).union(S), N, "", None, NO_KEY, "\x1b[13;28;0;1;26;1_"),
        (DOWN, ffi::GHOSTTY_KEY_ENTER, CAPS, N, "", None, NO_KEY, "\x1b[13;28;13;1;128;1_"),
        (DOWN, ffi::GHOSTTY_KEY_ENTER, CAPS.union(S), N, "", None, NO_KEY, "\x1b[13;28;13;1;144;1_"),
        (DOWN, ffi::GHOSTTY_KEY_NUMPAD_ENTER, N, N, "", None, NO_KEY, "\x1b[13;28;13;1;256;1_"),
        (DOWN, ffi::GHOSTTY_KEY_NUMPAD_ENTER, C, N, "", None, NO_KEY, "\x1b[13;28;10;1;264;1_"),
        (DOWN, ffi::GHOSTTY_KEY_NUMPAD_ENTER, S, N, "", None, NO_KEY, "\x1b[13;28;13;1;272;1_"),
        (DOWN, ffi::GHOSTTY_KEY_NUMPAD_ENTER, C.union(S), N, "", None, NO_KEY, "\x1b[13;28;0;1;280;1_"),
        (DOWN, ffi::GHOSTTY_KEY_NUMPAD_ENTER, C.union(A), N, "", None, NO_KEY, "\x1b[13;28;0;1;266;1_"),
        (DOWN, ffi::GHOSTTY_KEY_TAB, N, N, "\t", None, NO_KEY, "\x1b[9;15;9;1;0;1_"),
        (DOWN, ffi::GHOSTTY_KEY_TAB, S, N, "", None, NO_KEY, "\x1b[9;15;9;1;16;1_"),
        (DOWN, ffi::GHOSTTY_KEY_TAB, C, N, "", None, NO_KEY, "\x1b[9;15;0;1;8;1_"),
        (DOWN, ffi::GHOSTTY_KEY_TAB, C.union(S), N, "", None, NO_KEY, "\x1b[9;15;0;1;24;1_"),
        (DOWN, ffi::GHOSTTY_KEY_ESCAPE, N, N, "\x1b", None, NO_KEY, "\x1b[27;1;27;1;0;1_"),
        (UP, ffi::GHOSTTY_KEY_ESCAPE, N, N, "", None, NO_KEY, "\x1b[27;1;27;0;0;1_"),
        (DOWN, ffi::GHOSTTY_KEY_ESCAPE, S, N, "", None, NO_KEY, "\x1b[27;1;27;1;16;1_"),
        (DOWN, ffi::GHOSTTY_KEY_BACKSPACE, N, N, "\x7f", None, NO_KEY, "\x1b[8;14;8;1;0;1_"),
        (DOWN, ffi::GHOSTTY_KEY_BACKSPACE, S, N, "", None, NO_KEY, "\x1b[8;14;8;1;16;1_"),
        (DOWN, ffi::GHOSTTY_KEY_BACKSPACE, C, N, "", None, NO_KEY, "\x1b[8;14;127;1;8;1_"),
        (DOWN, ffi::GHOSTTY_KEY_BACKSPACE, C.union(S), N, "", None, NO_KEY, "\x1b[8;14;0;1;24;1_"),
        (DOWN, ffi::GHOSTTY_KEY_BACKSPACE, A, N, "", None, NO_KEY, "\x1b[8;14;8;1;2;1_"),
        (UP, ffi::GHOSTTY_KEY_BACKSPACE, A, N, "", None, NO_KEY, "\x1b[8;14;0;0;2;1_"),
        (DOWN, ffi::GHOSTTY_KEY_BACKSPACE, A.union(S), N, "", None, NO_KEY, "\x1b[8;14;8;1;18;1_"),
        (DOWN, ffi::GHOSTTY_KEY_BACKSPACE, C.union(A), N, "", None, NO_KEY, "\x1b[8;14;0;1;10;1_"),
        (DOWN, ffi::GHOSTTY_KEY_SPACE, N, N, " ", Some(' '), NO_KEY, "\x1b[32;57;32;1;0;1_"),
        (DOWN, ffi::GHOSTTY_KEY_SPACE, S, N, " ", Some(' '), NO_KEY, "\x1b[32;57;32;1;16;1_"),
        (DOWN, ffi::GHOSTTY_KEY_SPACE, C, N, "", Some(' '), NO_KEY, "\x1b[32;57;32;1;8;1_"),
        (DOWN, ffi::GHOSTTY_KEY_SPACE, C.union(S), N, "", Some(' '), NO_KEY, "\x1b[32;57;0;1;24;1_"),
    ]);
}

#[test]
#[rustfmt::skip]
fn arrow_editing_and_function_keys() {
    check(&[
        (DOWN, ffi::GHOSTTY_KEY_ARROW_UP, N, N, "", None, NO_KEY, "\x1b[38;72;0;1;256;1_"),
        (UP, ffi::GHOSTTY_KEY_ARROW_UP, N, N, "", None, NO_KEY, "\x1b[38;72;0;0;256;1_"),
        (DOWN, ffi::GHOSTTY_KEY_ARROW_DOWN, N, N, "", None, NO_KEY, "\x1b[40;80;0;1;256;1_"),
        (DOWN, ffi::GHOSTTY_KEY_ARROW_LEFT, N, N, "", None, NO_KEY, "\x1b[37;75;0;1;256;1_"),
        (DOWN, ffi::GHOSTTY_KEY_ARROW_RIGHT, N, N, "", None, NO_KEY, "\x1b[39;77;0;1;256;1_"),
        (DOWN, ffi::GHOSTTY_KEY_ARROW_UP, C, N, "", None, NO_KEY, "\x1b[38;72;0;1;264;1_"),
        (DOWN, ffi::GHOSTTY_KEY_ARROW_LEFT, S, N, "", None, NO_KEY, "\x1b[37;75;0;1;272;1_"),
        (DOWN, ffi::GHOSTTY_KEY_ARROW_RIGHT, A, N, "", None, NO_KEY, "\x1b[39;77;0;1;258;1_"),
        (UP, ffi::GHOSTTY_KEY_ARROW_RIGHT, A, N, "", None, NO_KEY, "\x1b[39;77;0;0;258;1_"),
        (DOWN, ffi::GHOSTTY_KEY_INSERT, N, N, "", None, NO_KEY, "\x1b[45;82;0;1;256;1_"),
        (DOWN, ffi::GHOSTTY_KEY_DELETE, N, N, "", None, NO_KEY, "\x1b[46;83;0;1;256;1_"),
        (DOWN, ffi::GHOSTTY_KEY_HOME, N, N, "", None, NO_KEY, "\x1b[36;71;0;1;256;1_"),
        (DOWN, ffi::GHOSTTY_KEY_END, N, N, "", None, NO_KEY, "\x1b[35;79;0;1;256;1_"),
        (DOWN, ffi::GHOSTTY_KEY_PAGE_UP, N, N, "", None, NO_KEY, "\x1b[33;73;0;1;256;1_"),
        (DOWN, ffi::GHOSTTY_KEY_PAGE_DOWN, N, N, "", None, NO_KEY, "\x1b[34;81;0;1;256;1_"),
        (DOWN, ffi::GHOSTTY_KEY_DELETE, C, N, "", None, NO_KEY, "\x1b[46;83;0;1;264;1_"),
        (DOWN, ffi::GHOSTTY_KEY_DELETE, S, N, "", None, NO_KEY, "\x1b[46;83;0;1;272;1_"),
        (DOWN, ffi::GHOSTTY_KEY_CONTEXT_MENU, N, N, "", None, NO_KEY, "\x1b[93;93;0;1;256;1_"),
        (DOWN, ffi::GHOSTTY_KEY_F1, N, N, "", None, NO_KEY, "\x1b[112;59;0;1;0;1_"),
        (DOWN, ffi::GHOSTTY_KEY_F2, N, N, "", None, NO_KEY, "\x1b[113;60;0;1;0;1_"),
        (DOWN, ffi::GHOSTTY_KEY_F5, N, N, "", None, NO_KEY, "\x1b[116;63;0;1;0;1_"),
        (DOWN, ffi::GHOSTTY_KEY_F10, N, N, "", None, NO_KEY, "\x1b[121;68;0;1;0;1_"),
        (DOWN, ffi::GHOSTTY_KEY_F12, N, N, "", None, NO_KEY, "\x1b[123;88;0;1;0;1_"),
        (DOWN, ffi::GHOSTTY_KEY_F13, N, N, "", None, NO_KEY, "\x1b[124;100;0;1;0;1_"),
        (DOWN, ffi::GHOSTTY_KEY_F1, S, N, "", None, NO_KEY, "\x1b[112;59;0;1;16;1_"),
        (DOWN, ffi::GHOSTTY_KEY_F5, C, N, "", None, NO_KEY, "\x1b[116;63;0;1;8;1_"),
        (DOWN, ffi::GHOSTTY_KEY_PAUSE, N, N, "", None, NO_KEY, "\x1b[19;69;0;1;0;1_"),
        (DOWN, ffi::GHOSTTY_KEY_PAUSE, C, N, "", None, NO_KEY, "\x1b[3;70;3;1;264;1_"),
        (UP, ffi::GHOSTTY_KEY_PAUSE, C, N, "", None, NO_KEY, "\x1b[3;70;3;0;264;1_"),
        (UP, ffi::GHOSTTY_KEY_PAUSE, C.union(CR), N, "", None, NO_KEY, "\x1b[3;70;3;0;260;1_"),
        (DOWN, ffi::GHOSTTY_KEY_PAUSE, C.union(A), N, "", None, NO_KEY, "\x1b[3;70;0;1;266;1_"),
        (UP, ffi::GHOSTTY_KEY_PAUSE, C.union(A), N, "", None, NO_KEY, "\x1b[3;70;0;0;266;1_"),
    ]);
}

#[test]
#[rustfmt::skip]
fn keypad() {
    check(&[
        (DOWN, ffi::GHOSTTY_KEY_NUMPAD_0, N, N, "", None, NO_KEY, "\x1b[45;82;0;1;0;1_"),
        (DOWN, ffi::GHOSTTY_KEY_NUMPAD_1, N, N, "", None, NO_KEY, "\x1b[35;79;0;1;0;1_"),
        (DOWN, ffi::GHOSTTY_KEY_NUMPAD_5, N, N, "", None, NO_KEY, "\x1b[12;76;0;1;0;1_"),
        (DOWN, ffi::GHOSTTY_KEY_NUMPAD_8, N, N, "", None, NO_KEY, "\x1b[38;72;0;1;0;1_"),
        (DOWN, ffi::GHOSTTY_KEY_NUMPAD_DECIMAL, N, N, "", None, NO_KEY, "\x1b[46;83;0;1;0;1_"),
        (DOWN, ffi::GHOSTTY_KEY_NUMPAD_ADD, N, N, "+", None, NO_KEY, "\x1b[107;78;43;1;0;1_"),
        (DOWN, ffi::GHOSTTY_KEY_NUMPAD_SUBTRACT, N, N, "-", None, NO_KEY, "\x1b[109;74;45;1;0;1_"),
        (DOWN, ffi::GHOSTTY_KEY_NUMPAD_MULTIPLY, N, N, "*", None, NO_KEY, "\x1b[106;55;42;1;0;1_"),
        (DOWN, ffi::GHOSTTY_KEY_NUMPAD_DIVIDE, N, N, "/", None, NO_KEY, "\x1b[111;53;47;1;256;1_"),
        (DOWN, ffi::GHOSTTY_KEY_NUMPAD_EQUAL, N, N, "", None, NO_KEY, "\x1b[12;89;0;1;0;1_"),
        (DOWN, ffi::GHOSTTY_KEY_NUMPAD_UP, N, N, "", None, NO_KEY, "\x1b[38;72;0;1;0;1_"),
        (DOWN, ffi::GHOSTTY_KEY_NUMPAD_INSERT, NUM, N, "", None, NO_KEY, "\x1b[45;82;0;1;32;1_"),
        (DOWN, ffi::GHOSTTY_KEY_NUMPAD_0, NUM, N, "0", None, NO_KEY, "\x1b[96;82;48;1;32;1_"),
        (UP, ffi::GHOSTTY_KEY_NUMPAD_0, NUM, N, "", None, NO_KEY, "\x1b[96;82;48;0;32;1_"),
        (DOWN, ffi::GHOSTTY_KEY_NUMPAD_1, NUM, N, "1", None, NO_KEY, "\x1b[97;79;49;1;32;1_"),
        (DOWN, ffi::GHOSTTY_KEY_NUMPAD_5, NUM, N, "5", None, NO_KEY, "\x1b[101;76;53;1;32;1_"),
        (DOWN, ffi::GHOSTTY_KEY_NUMPAD_8, NUM, N, "8", None, NO_KEY, "\x1b[104;72;56;1;32;1_"),
        (DOWN, ffi::GHOSTTY_KEY_NUMPAD_DECIMAL, NUM, N, ".", None, NO_KEY, "\x1b[110;83;46;1;32;1_"),
        (DOWN, ffi::GHOSTTY_KEY_NUMPAD_ADD, NUM, N, "+", None, NO_KEY, "\x1b[107;78;43;1;32;1_"),
        (DOWN, ffi::GHOSTTY_KEY_NUMPAD_DIVIDE, NUM, N, "/", None, NO_KEY, "\x1b[111;53;47;1;288;1_"),
        (DOWN, ffi::GHOSTTY_KEY_NUMPAD_ENTER, NUM, N, "", None, NO_KEY, "\x1b[13;28;13;1;288;1_"),
        (DOWN, ffi::GHOSTTY_KEY_ARROW_UP, NUM, N, "", None, NO_KEY, "\x1b[38;72;0;1;288;1_"),
        (DOWN, ffi::GHOSTTY_KEY_NUMPAD_8, NUM.union(S), N, "", None, NO_KEY, "\x1b[38;72;0;1;32;1_"),
        (DOWN, ffi::GHOSTTY_KEY_NUMPAD_8, NUM.union(C), N, "", None, NO_KEY, "\x1b[104;72;0;1;40;1_"),
        (DOWN, ffi::GHOSTTY_KEY_NUMPAD_8, N, N, "8", Some('8'), NO_KEY, "\x1b[104;72;56;1;32;1_"),
        (UP, ffi::GHOSTTY_KEY_NUMPAD_8, N, N, "", Some('8'), NO_KEY, "\x1b[104;72;56;0;32;1_"),
        (DOWN, ffi::GHOSTTY_KEY_NUMPAD_8, S, N, "8", Some('8'), NO_KEY, "\x1b[104;72;56;1;48;1_"),
        (DOWN, ffi::GHOSTTY_KEY_NUMPAD_DECIMAL, N, N, ",", Some(','), NO_KEY, "\x1b[110;83;44;1;32;1_"),
    ]);
}

#[test]
#[rustfmt::skip]
fn modifier_and_lock_keys_alone() {
    check(&[
        (DOWN, ffi::GHOSTTY_KEY_SHIFT_LEFT, S, N, "", None, NO_KEY, "\x1b[16;42;0;1;16;1_"),
        (UP, ffi::GHOSTTY_KEY_SHIFT_LEFT, N, N, "", None, NO_KEY, "\x1b[16;42;0;0;0;1_"),
        (UP, ffi::GHOSTTY_KEY_SHIFT_LEFT, S, N, "", None, NO_KEY, "\x1b[16;42;0;0;0;1_"),
        (DOWN, ffi::GHOSTTY_KEY_SHIFT_RIGHT, S.union(SR), N, "", None, NO_KEY, "\x1b[16;54;0;1;16;1_"),
        (DOWN, ffi::GHOSTTY_KEY_CONTROL_LEFT, C, N, "", None, NO_KEY, "\x1b[17;29;0;1;8;1_"),
        (UP, ffi::GHOSTTY_KEY_CONTROL_LEFT, N, N, "", None, NO_KEY, "\x1b[17;29;0;0;0;1_"),
        (DOWN, ffi::GHOSTTY_KEY_CONTROL_RIGHT, C, N, "", None, NO_KEY, "\x1b[17;29;0;1;260;1_"),
        (UP, ffi::GHOSTTY_KEY_CONTROL_RIGHT, C, N, "", None, NO_KEY, "\x1b[17;29;0;0;256;1_"),
        (DOWN, ffi::GHOSTTY_KEY_ALT_LEFT, A, N, "", None, NO_KEY, "\x1b[18;56;0;1;2;1_"),
        (UP, ffi::GHOSTTY_KEY_ALT_LEFT, N, N, "", None, NO_KEY, "\x1b[18;56;0;0;0;1_"),
        (DOWN, ffi::GHOSTTY_KEY_ALT_RIGHT, A.union(AR), N, "", None, NO_KEY, "\x1b[18;56;0;1;257;1_"),
        (UP, ffi::GHOSTTY_KEY_ALT_RIGHT, N, N, "", None, NO_KEY, "\x1b[18;56;0;0;256;1_"),
        (DOWN, ffi::GHOSTTY_KEY_SHIFT_LEFT, C.union(S), N, "", None, NO_KEY, "\x1b[16;42;0;1;24;1_"),
        (UP, ffi::GHOSTTY_KEY_SHIFT_LEFT, C, N, "", None, NO_KEY, "\x1b[16;42;0;0;8;1_"),
        (DOWN, ffi::GHOSTTY_KEY_META_LEFT, W, N, "", None, NO_KEY, "\x1b[91;91;0;1;256;1_"),
        (UP, ffi::GHOSTTY_KEY_META_LEFT, N, N, "", None, NO_KEY, "\x1b[91;91;0;0;256;1_"),
        (DOWN, ffi::GHOSTTY_KEY_CAPS_LOCK, CAPS, N, "", None, NO_KEY, "\x1b[20;58;0;1;128;1_"),
        (DOWN, ffi::GHOSTTY_KEY_CAPS_LOCK, N, N, "", None, NO_KEY, "\x1b[20;58;0;1;0;1_"),
        (DOWN, ffi::GHOSTTY_KEY_NUM_LOCK, NUM, N, "", None, NO_KEY, "\x1b[144;69;0;1;288;1_"),
        (DOWN, ffi::GHOSTTY_KEY_NUM_LOCK, N, N, "", None, NO_KEY, "\x1b[144;69;0;1;256;1_"),
    ]);
}

#[test]
#[rustfmt::skip]
fn other_layouts() {
    check(&[
        (DOWN, ffi::GHOSTTY_KEY_Y, N, N, "z", Some('z'), NO_KEY, "\x1b[90;21;122;1;0;1_"),
        (DOWN, ffi::GHOSTTY_KEY_DIGIT_1, N, N, "&", Some('&'), NO_KEY, "\x1b[49;2;38;1;0;1_"),
        (UP, ffi::GHOSTTY_KEY_DIGIT_1, N, N, "", Some('&'), NO_KEY, "\x1b[49;2;38;0;0;1_"),
        (UP, ffi::GHOSTTY_KEY_Q, S, N, "", Some('a'), NO_KEY, "\x1b[65;16;65;0;16;1_"),
        (DOWN, ffi::GHOSTTY_KEY_F, N, N, "а", Some('\u{430}'), NO_KEY, "\x1b[70;33;1072;1;0;1_"),
        (DOWN, ffi::GHOSTTY_KEY_F, C, N, "", Some('\u{430}'), NO_KEY, "\x1b[70;33;6;1;8;1_"),
        (DOWN, ffi::GHOSTTY_KEY_Q, C.union(A).union(AR), C.union(A), "@", Some('q'), NO_KEY, "\x1b[81;16;64;1;9;1_"),
    ]);
}

#[test]
#[rustfmt::skip]
fn punctuation_on_other_layouts() {
    check(&[
        (DOWN, ffi::GHOSTTY_KEY_BRACKET_RIGHT, N, N, "+", Some('+'), NO_KEY, "\x1b[187;27;43;1;0;1_"),
        (DOWN, ffi::GHOSTTY_KEY_BRACKET_RIGHT, C, N, "", Some('+'), NO_KEY, "\x1b[187;27;29;1;8;1_"),
        (DOWN, ffi::GHOSTTY_KEY_BRACKET_RIGHT, C.union(A).union(AR), C.union(A), "~", Some('+'), NO_KEY, "\x1b[187;27;126;1;9;1_"),
        (DOWN, ffi::GHOSTTY_KEY_SLASH, N, N, "-", Some('-'), NO_KEY, "\x1b[189;53;45;1;0;1_"),
        (DOWN, ffi::GHOSTTY_KEY_SLASH, C, N, "", Some('-'), NO_KEY, "\x1b[189;53;0;1;8;1_"),
        (DOWN, ffi::GHOSTTY_KEY_SLASH, C.union(S), N, "", Some('-'), NO_KEY, "\x1b[189;53;31;1;24;1_"),
        (DOWN, ffi::GHOSTTY_KEY_MINUS, N, N, "ß", Some('ß'), NO_KEY, "\x1b[219;12;223;1;0;1_"),
        (DOWN, ffi::GHOSTTY_KEY_MINUS, C.union(S), N, "", Some('ß'), NO_KEY, "\x1b[219;12;0;1;24;1_"),
        (DOWN, ffi::GHOSTTY_KEY_BRACKET_LEFT, C, N, "", Some('ü'), NO_KEY, "\x1b[219;26;27;1;8;1_"),
        (DOWN, ffi::GHOSTTY_KEY_BACKSLASH, C, N, "", Some('#'), NO_KEY, "\x1b[220;43;28;1;8;1_"),
        (DOWN, ffi::GHOSTTY_KEY_Y, C, N, "", Some('z'), NO_KEY, "\x1b[90;21;26;1;8;1_"),
        (DOWN, ffi::GHOSTTY_KEY_MINUS, N, N, "+", Some('+'), NO_KEY, "\x1b[187;12;43;1;0;1_"),
        (DOWN, ffi::GHOSTTY_KEY_MINUS, C.union(S), N, "", Some('+'), NO_KEY, "\x1b[187;12;0;1;24;1_"),
        (DOWN, ffi::GHOSTTY_KEY_BRACKET_LEFT, N, N, "å", Some('å'), NO_KEY, "\x1b[221;26;229;1;0;1_"),
        (DOWN, ffi::GHOSTTY_KEY_BRACKET_LEFT, C, N, "", Some('å'), NO_KEY, "\x1b[221;26;27;1;8;1_"),
        (DOWN, ffi::GHOSTTY_KEY_SLASH, C, N, "", Some('-'), NO_KEY, "\x1b[189;53;0;1;8;1_"),
        (DOWN, ffi::GHOSTTY_KEY_MINUS, C.union(S), N, "", Some('\''), NO_KEY, "\x1b[189;12;0;1;24;1_"),
        (DOWN, ffi::GHOSTTY_KEY_SEMICOLON, N, N, "ñ", Some('ñ'), NO_KEY, "\x1b[192;39;241;1;0;1_"),
        (DOWN, ffi::GHOSTTY_KEY_M, N, N, ".", Some('.'), NO_KEY, "\x1b[190;50;46;1;0;1_"),
        (DOWN, ffi::GHOSTTY_KEY_SLASH, N, N, ".", Some('.'), NO_KEY, "\x1b[191;53;46;1;0;1_"),
        (DOWN, ffi::GHOSTTY_KEY_QUOTE, N, N, "-", Some('-'), NO_KEY, "\x1b[189;40;45;1;0;1_"),
        (DOWN, ffi::GHOSTTY_KEY_QUOTE, C.union(S), N, "", Some('-'), NO_KEY, "\x1b[189;40;31;1;24;1_"),
        (DOWN, ffi::GHOSTTY_KEY_DIGIT_1, N, N, "+", Some('+'), NO_KEY, "\x1b[49;2;43;1;0;1_"),
    ]);
}

#[test]
#[rustfmt::skip]
fn windows_key_data() {
    check(&[
        (DOWN, ffi::GHOSTTY_KEY_BRACKET_LEFT, N, N, "ü", Some('ü'), win(0xBA, 0x1A, false, Some(252)), "\x1b[186;26;252;1;0;1_"),
        (DOWN, ffi::GHOSTTY_KEY_BRACKET_LEFT, C, N, "", Some('ü'), win(0xBA, 0x1A, false, Some(0x1B)), "\x1b[186;26;27;1;8;1_"),
        (DOWN, ffi::GHOSTTY_KEY_BACKSLASH, N, N, "#", Some('#'), win(0xBF, 0x2B, false, Some(35)), "\x1b[191;43;35;1;0;1_"),
        (DOWN, ffi::GHOSTTY_KEY_BACKSLASH, C, N, "", Some('#'), win(0xBF, 0x2B, false, Some(0x1C)), "\x1b[191;43;28;1;8;1_"),
        (DOWN, ffi::GHOSTTY_KEY_INTL_BACKSLASH, C, N, "", Some('<'), win(0xE2, 0x56, false, Some(0)), "\x1b[226;86;0;1;8;1_"),
        (DOWN, ffi::GHOSTTY_KEY_MINUS, N, N, "'", Some('\''), win(0xDB, 0x0C, false, Some(39)), "\x1b[219;12;39;1;0;1_"),
        (DOWN, ffi::GHOSTTY_KEY_MINUS, C.union(S), N, "", Some('\''), win(0xDB, 0x0C, false, Some(0)), "\x1b[219;12;0;1;24;1_"),
        (DOWN, ffi::GHOSTTY_KEY_SLASH, C, N, "", Some('-'), win(0xBD, 0x35, false, Some(0x1F)), "\x1b[189;53;31;1;8;1_"),
        (DOWN, ffi::GHOSTTY_KEY_SLASH, C.union(S), N, "", Some('-'), win(0xBD, 0x35, false, Some(0)), "\x1b[189;53;0;1;24;1_"),
        (DOWN, ffi::GHOSTTY_KEY_BRACKET_LEFT, N, N, "@", Some('@'), win(0xC0, 0x1A, false, Some(64)), "\x1b[192;26;64;1;0;1_"),
        (DOWN, ffi::GHOSTTY_KEY_BRACKET_LEFT, C, N, "", Some('@'), win(0xC0, 0x1A, false, Some(0)), "\x1b[192;26;0;1;8;1_"),
        (DOWN, ffi::GHOSTTY_KEY_BRACKET_RIGHT, C, N, "", Some('['), win(0xDB, 0x1B, false, Some(0x1B)), "\x1b[219;27;27;1;8;1_"),
        (DOWN, ffi::GHOSTTY_KEY_QUOTE, N, N, ":", Some(':'), win(0xBA, 0x28, false, Some(58)), "\x1b[186;40;58;1;0;1_"),
        (DOWN, ffi::GHOSTTY_KEY_INTL_RO, N, N, "\\", Some('\\'), win(0xE2, 0x73, false, Some(92)), "\x1b[226;115;92;1;0;1_"),
        (DOWN, ffi::GHOSTTY_KEY_BRACKET_LEFT, N, N, "ü", Some('ü'), win(0xBA, 0x00, false, None), "\x1b[186;26;252;1;0;1_"),
        (DOWN, ffi::GHOSTTY_KEY_Y, C, N, "", None, win(0x5A, 0x00, false, None), "\x1b[90;21;26;1;8;1_"),
        (DOWN, ffi::GHOSTTY_KEY_A, N, N, "a", Some('a'), win(0x00, 0x10, false, None), "\x1b[65;16;97;1;0;1_"),
        (DOWN, ffi::GHOSTTY_KEY_SLASH, C, N, "", Some('-'), win(0x00, 0x00, false, Some(0x1F)), "\x1b[189;53;31;1;8;1_"),
        (DOWN, ffi::GHOSTTY_KEY_A, N, N, "a", Some('a'), win(0x00, 0x00, true, None), "\x1b[65;30;97;1;0;1_"),
        (DOWN, ffi::GHOSTTY_KEY_Y, N, N, "y", Some('y'), win(0x00, 0x2C, false, None), "\x1b[89;44;121;1;0;1_"),
        (DOWN, ffi::GHOSTTY_KEY_Z, N, N, "y", Some('y'), NO_KEY, "\x1b[89;44;121;1;0;1_"),
        (UP, ffi::GHOSTTY_KEY_BRACKET_LEFT, N, N, "", Some('ü'), win(0xBA, 0x1A, false, None), "\x1b[186;26;252;0;0;1_"),
        (DOWN, ffi::GHOSTTY_KEY_UNIDENTIFIED, N, N, "a", None, win(0x41, 0x1E, false, Some(97)), "\x1b[65;30;97;1;0;1_"),
        (UP, ffi::GHOSTTY_KEY_UNIDENTIFIED, N, N, "", None, win(0x41, 0x1E, false, Some(97)), "\x1b[65;30;97;0;0;1_"),
        (DOWN, ffi::GHOSTTY_KEY_A, N, N, "あ", Some('a'), win(0xE5, 0x1E, false, None), "あ"),
        (DOWN, ffi::GHOSTTY_KEY_A, N, N, "😀", Some('a'), win(0x41, 0x1E, false, Some(0xD83D)), "\x1b[65;30;55357;1;0;1_\x1b[65;30;56832;1;0;1_"),
        (DOWN, ffi::GHOSTTY_KEY_A, N, N, "", Some('a'), win(0x41, 0x1E, false, Some(0xDE00)), "\x1b[65;30;56832;1;0;1_"),
        (DOWN, ffi::GHOSTTY_KEY_NUMPAD_8, N, N, "", None, win(0x26, 0x48, false, Some(0)), "\x1b[38;72;0;1;0;1_"),
        (DOWN, ffi::GHOSTTY_KEY_NUMPAD_8, NUM.union(S), N, "", None, win(0x26, 0x48, false, Some(0)), "\x1b[38;72;0;1;32;1_"),
        (DOWN, ffi::GHOSTTY_KEY_NUMPAD_8, NUM, N, "8", None, win(0x68, 0x48, false, Some(56)), "\x1b[104;72;56;1;32;1_"),
        (DOWN, ffi::GHOSTTY_KEY_NUMPAD_8, NUM.union(C), N, "", None, win(0x68, 0x48, false, Some(0)), "\x1b[104;72;0;1;40;1_"),
        (DOWN, ffi::GHOSTTY_KEY_NUMPAD_UP, N, N, "", None, win(0x26, 0x00, false, None), "\x1b[38;72;0;1;0;1_"),
        (DOWN, ffi::GHOSTTY_KEY_NUMPAD_8, N, N, "", None, win(0x26, 0x00, false, None), "\x1b[38;72;0;1;0;1_"),
        (DOWN, ffi::GHOSTTY_KEY_PAUSE, C, N, "", None, win(0x03, 0x46, true, Some(0x03)), "\x1b[3;70;3;1;264;1_"),
        (DOWN, ffi::GHOSTTY_KEY_PAUSE, C.union(A), N, "", None, win(0x03, 0x46, true, Some(0)), "\x1b[3;70;0;1;266;1_"),
        (DOWN, ffi::GHOSTTY_KEY_PAUSE, C, N, "", None, win(0x03, 0x00, false, None), "\x1b[3;70;3;1;264;1_"),
        (DOWN, ffi::GHOSTTY_KEY_NUMPAD_ENTER, N, N, "", None, win(0x0D, 0x1C, true, Some(13)), "\x1b[13;28;13;1;256;1_"),
        (DOWN, ffi::GHOSTTY_KEY_CONTROL_RIGHT, C.union(CR), N, "", None, win(0x11, 0x1D, true, Some(0)), "\x1b[17;29;0;1;260;1_"),
    ]);
}

#[test]
#[rustfmt::skip]
fn text_that_no_single_key_typed() {
    check(&[
        (DOWN, ffi::GHOSTTY_KEY_UNIDENTIFIED, N, N, "日本語", None, NO_KEY, "日本語"),
        (DOWN, ffi::GHOSTTY_KEY_ENTER, N, N, "あ", None, NO_KEY, "あ"),
        (DOWN, ffi::GHOSTTY_KEY_E, N, N, "e\u{301}", Some('e'), NO_KEY, "e\u{301}"),
        (DOWN, ffi::GHOSTTY_KEY_UNIDENTIFIED, N, N, "", None, NO_KEY, ""),
        (UP, ffi::GHOSTTY_KEY_UNIDENTIFIED, N, N, "日", None, NO_KEY, ""),
        (DOWN, ffi::GHOSTTY_KEY_FN, N, N, "", None, NO_KEY, ""),
        (DOWN, ffi::GHOSTTY_KEY_A, N, N, "😀", Some('\u{1f600}'), NO_KEY, "\x1b[65;30;55357;1;0;1_\x1b[65;30;56832;1;0;1_"),
        (UP, ffi::GHOSTTY_KEY_A, N, N, "", Some('\u{1f600}'), NO_KEY, "\x1b[65;30;0;0;0;1_"),
    ]);
}

#[test]
fn repeat() {
    let mut terminal = Terminal::new(80, 24).unwrap();
    let event = KeyEvent {
        action: KeyAction::Repeat,
        text: "b",
        unshifted: Some('b'),
        key: Key(ffi::GHOSTTY_KEY_B),
        ..KeyEvent::default()
    };
    let options = KeyOptions {
        win32_input: true,
        ..KeyOptions::default()
    };
    let mut encoder = KeyEncoder::new().unwrap();
    let mut encode = |event| encoder.encode_with_options(&mut terminal, event, options).unwrap();
    assert_eq!(encode(&event), b"\x1b[66;48;98;1;0;1_");
    let composing = KeyEvent {
        composing: true,
        ..event
    };
    assert!(
        encode(&composing).is_empty(),
        "a key of a composition is the input method's"
    );
}

#[test]
fn kitty_flags_take_precedence_until_the_encoder_is_legacy_only() {
    let mut terminal = Terminal::new(80, 24).unwrap();
    // the terminal's mode alone turns no records on
    terminal.vt_write(b"\x1b[?9001h\x1b[>1u");
    let mut encoder = KeyEncoder::new().unwrap();
    let escape = KeyEvent {
        key: Key::ESCAPE,
        ..KeyEvent::default()
    };
    let records = KeyOptions {
        win32_input: true,
        ..KeyOptions::default()
    };
    let mut encode = |encoder: &mut KeyEncoder, options| {
        let bytes = encoder.encode_with_options(&mut terminal, &escape, options).unwrap();
        String::from_utf8(bytes).unwrap()
    };
    assert_eq!(encode(&mut encoder, records), "\x1b[27u");
    encoder.set_legacy_only(true);
    assert_eq!(encode(&mut encoder, records), "\x1b[27;1;27;1;0;1_");
    assert_eq!(encode(&mut encoder, KeyOptions::default()), "\x1b");
}
