#![cfg(feature = "local")]
//! Input through a real PTY: keys encoded for the modes the program set (legacy, application cursor keys, the Kitty
//! keyboard protocol), mouse reports, focus reports and pastes reach the child as the bytes it asked for.
//!
//! Each child turns its terminal raw, sets the modes under test, prints `ready` (so the VT has processed the modes
//! before any key is encoded) and copies its input to a file.
//!
//! Unix only: the children are POSIX shell scripts whose output the tests pin byte for byte, which Windows'
//! pseudoconsole re-renders; `platform.rs` runs a pane's launch, echo, resize, exit, selection and search there.
#![cfg(unix)]

#[expect(dead_code, reason = "the frame and file-content helpers serve the other test files")]
mod support;

use std::fmt::Write as _;

use ngterm_core::ghostty_config::binds::{KeyAction, Mods, PhysicalKey};
use ngterm_term::{
    ClipboardLocation, GridPoint, KeyInput, ModSides, MouseAction, MouseButton, MouseInput, Padding, PaneConfig,
    PaneError, Paste, PasteSource, Scroll, TextRegion, Typing, Wheel, WheelInput, Win32Key,
};
use support::{Fixture, SIZE, TestResult, spawn, spawn_with, wait_file, wait_text};

/// A child in raw mode that sets `modes`, says `ready` and copies its input to `$DIR/in`.
fn recorder(modes: &str) -> TestResult<Fixture> {
    recorder_with(modes, &PaneConfig::new(SIZE))
}

fn recorder_with(modes: &str, config: &PaneConfig) -> TestResult<Fixture> {
    let fixture = spawn_with(
        &format!("stty raw -echo; printf '{modes}'; printf ready; exec cat > \"$DIR/in\""),
        config,
    )?;
    wait_text(&fixture.pane, "ready");
    Ok(fixture)
}

/// What the child received, once it holds `expected.len()` bytes.
fn received(fixture: &Fixture, expected: &[u8]) -> Vec<u8> {
    wait_file(&fixture.path("in"), expected.len())
}

/// The key named `name` (a misspelt name encodes as an unidentified key, and the test fails on its bytes).
fn key(name: &str) -> PhysicalKey {
    PhysicalKey::new(name).unwrap_or(PhysicalKey::UNIDENTIFIED)
}

fn press<'a>(name: &str, mods: Mods, text: &'a str) -> KeyInput<'a> {
    KeyInput::press(key(name), mods, text)
}

/// Send each key and the bytes they should produce, then check the child got exactly those, in order.
fn type_keys(fixture: &Fixture, keys: &[(KeyInput<'_>, &[u8])]) -> TestResult {
    let mut expected = Vec::new();
    for (input, bytes) in keys {
        assert_eq!(fixture.pane.key(input)?, !bytes.is_empty(), "{input:?}");
        expected.extend_from_slice(bytes);
    }
    let got = received(fixture, &expected);
    assert_eq!(String::from_utf8_lossy(&got), String::from_utf8_lossy(&expected));
    Ok(())
}

#[test]
fn legacy_encodings_follow_the_cursor_key_mode() -> TestResult {
    let fixture = recorder("")?;
    type_keys(
        &fixture,
        &[
            (press("key_a", Mods::empty(), "a"), b"a"),
            (press("key_a", Mods::SHIFT, "A"), b"A"),
            (press("arrow_up", Mods::empty(), ""), b"\x1b[A"),
            (press("arrow_left", Mods::CTRL, ""), b"\x1b[1;5D"),
            (press("f1", Mods::empty(), ""), b"\x1bOP"),
            (press("f5", Mods::empty(), ""), b"\x1b[15~"),
            (press("f12", Mods::SHIFT, ""), b"\x1b[24;2~"),
            (press("key_c", Mods::CTRL, "c"), b"\x03"),
            // macOS's Option sends its text unless `macos-option-as-alt`; elsewhere Alt prefixes ESC
            (
                press("key_x", Mods::ALT, "x"),
                if cfg!(target_os = "macos") {
                    &b"x"[..]
                } else {
                    &b"\x1bx"[..]
                },
            ),
            (press("enter", Mods::empty(), ""), b"\r"),
            (press("backspace", Mods::empty(), ""), b"\x7f"),
            (press("tab", Mods::SHIFT, ""), b"\x1b[Z"),
            // a lone modifier and a release send nothing
            (press("shift_left", Mods::SHIFT, ""), b""),
            (
                KeyInput {
                    action: KeyAction::Release,
                    ..press("key_a", Mods::empty(), "a")
                },
                b"",
            ),
        ],
    )?;
    let app = recorder("\\033[?1h")?;
    type_keys(&app, &[(press("arrow_up", Mods::empty(), ""), b"\x1bOA")])
}

#[test]
fn kitty_encodings_follow_the_flags_the_program_pushed() -> TestResult {
    // disambiguate escape codes (flag 1)
    let fixture = recorder("\\033[>1u")?;
    type_keys(
        &fixture,
        &[
            (press("escape", Mods::empty(), ""), b"\x1b[27u"),
            (press("key_c", Mods::CTRL, "c"), b"\x1b[99;5u"),
            (press("key_x", Mods::ALT, "x"), b"\x1b[120;3u"),
            (press("key_a", Mods::empty(), "a"), b"a"),
            (press("enter", Mods::empty(), ""), b"\r"),
            (press("arrow_up", Mods::empty(), ""), b"\x1b[A"),
            (press("f5", Mods::empty(), ""), b"\x1b[15~"),
        ],
    )?;
    // report event types too (flags 1 + 2): a release is reported
    let events = recorder("\\033[>3u")?;
    type_keys(
        &events,
        &[(
            KeyInput {
                action: KeyAction::Release,
                ..press("key_c", Mods::CTRL, "c")
            },
            b"\x1b[99;5:3u",
        )],
    )
}

#[test]
fn legacy_keys_ignore_the_kitty_and_modify_other_keys_modes() -> TestResult {
    let config = PaneConfig {
        legacy_keys: true,
        ..PaneConfig::new(SIZE)
    };
    let fixture = recorder_with("\\033[>1u\\033[>4;2m", &config)?;
    type_keys(
        &fixture,
        &[
            (press("escape", Mods::empty(), ""), b"\x1b"),
            (press("key_c", Mods::CTRL, "c"), b"\x03"),
            (press("tab", Mods::SHIFT, ""), b"\x1b[Z"),
            (press("key_a", Mods::empty(), "a"), b"a"),
        ],
    )
}

fn win32_config() -> PaneConfig {
    PaneConfig {
        legacy_keys: true,
        win32_input: true,
        ..PaneConfig::new(SIZE)
    }
}

/// `input` as a Windows keyboard makes it, whose Alt is Alt also when the test runs on macOS.
fn windows_key(input: KeyInput<'_>, virtual_key: u8, scan_code: u8, character: u8) -> KeyInput<'_> {
    KeyInput {
        macos_option_as_alt: true,
        win32: Some(Win32Key {
            virtual_key,
            scan_code,
            extended: false,
            character: Some(character.into()),
        }),
        ..input
    }
}

/// `input` from an extended key: the keypad's Enter, Pause with Ctrl, Menu.
fn extended(input: KeyInput<'_>) -> KeyInput<'_> {
    KeyInput {
        win32: input.win32.map(|native| Win32Key {
            extended: true,
            ..native
        }),
        ..input
    }
}

fn released(input: KeyInput<'_>) -> KeyInput<'_> {
    KeyInput {
        action: KeyAction::Release,
        ..input
    }
}

#[test]
fn a_windows_key_goes_as_a_record_while_the_console_host_asks_for_it() -> TestResult {
    let fixture = recorder_with("\\033[?9001h\\033[>3u", &win32_config())?;
    let a = windows_key(press("key_a", Mods::empty(), "a"), 65, 30, b'a');
    let backtab = windows_key(press("tab", Mods::SHIFT, ""), 9, 15, b'\t');
    let ctrl_c = windows_key(press("key_c", Mods::CTRL, "c"), 67, 46, 3);
    let alt_esc = windows_key(press("escape", Mods::ALT, ""), 27, 1, 27);
    let shift_enter = windows_key(press("enter", Mods::SHIFT, ""), 13, 28, 13);
    let ctrl_shift_c = KeyInput {
        unshifted: Some('c'),
        consumed: Mods::SHIFT,
        ..windows_key(press("key_c", Mods::CTRL | Mods::SHIFT, "C"), 67, 46, 3)
    };
    let f13 = windows_key(press("f13", Mods::empty(), ""), 124, 100, 0);
    let f3 = windows_key(press("f3", Mods::empty(), ""), 114, 61, 0);
    let ctrl_f3 = windows_key(press("f3", Mods::CTRL, ""), 114, 61, 0);
    let ctrl_0 = windows_key(press("digit_0", Mods::CTRL, "0"), 48, 11, 0);
    let pause = windows_key(press("pause", Mods::empty(), ""), 19, 69, 0);
    let keypad_up = windows_key(press("numpad_8", Mods::empty(), ""), 38, 72, 0);
    let alt_gr_8 = KeyInput {
        unshifted: Some('8'),
        consumed: Mods::CTRL | Mods::ALT,
        sides: ModSides::ALT,
        ..windows_key(press("digit_8", Mods::CTRL | Mods::ALT, "["), 56, 9, b'[')
    };
    let two_marks = windows_key(press("key_x", Mods::empty(), "^x"), 88, 45, b'^');
    let accent_and_at = KeyInput {
        unshifted: None,
        consumed: Mods::CTRL | Mods::ALT,
        sides: ModSides::ALT,
        ..windows_key(press("key_q", Mods::CTRL | Mods::ALT, "^@"), 81, 16, b'@')
    };
    type_keys(
        &fixture,
        &[
            (a, b"\x1b[65;30;97;1;0;1_"),
            (
                KeyInput {
                    action: KeyAction::Repeat,
                    ..a
                },
                b"\x1b[65;30;97;1;0;1_",
            ),
            (backtab, b"\x1b[9;15;9;1;16;1_"),
            (released(a), b"\x1b[65;30;97;0;0;1_"),
            (released(backtab), b"\x1b[9;15;9;0;16;1_"),
            (ctrl_c, b"\x1b[67;46;3;1;8;1_"),
            (released(ctrl_c), b"\x1b[67;46;3;0;8;1_"),
            // each release goes one time, and only after its press went
            (released(ctrl_c), b""),
            // the console host has no virtual terminal encoding for the records of these
            (alt_esc, b"\x1b\x1b"),
            (released(alt_esc), b""),
            (shift_enter, b"\x1b[27;2;13~"),
            (released(shift_enter), b""),
            (ctrl_shift_c, b"\x1b[99;6u"),
            (released(ctrl_shift_c), b""),
            (f13, b"\x1b[25~"),
            (released(f13), b""),
            (ctrl_f3, b"\x1b[13;5~"),
            (f3, b"\x1b[114;61;0;1;0;1_"),
            (ctrl_0, b"0"),
            (pause, b""),
            // the keypad's Up without Num Lock, whose legacy bytes are the digit
            (keypad_up, b"\x1b[38;72;0;1;0;1_"),
            (alt_gr_8, b"\x1b[56;9;91;1;9;1_"),
            (two_marks, b"^x"),
            (released(two_marks), b""),
            (accent_and_at, b"^@"),
            (released(accent_and_at), b""),
            // input that no Windows key made
            (press("enter", Mods::empty(), ""), b"\r"),
        ],
    )
}

#[test]
fn a_windows_key_that_its_record_would_lose_keeps_its_legacy_bytes() -> TestResult {
    let ctrl_alt = Mods::CTRL | Mods::ALT;
    let keys: [(KeyInput<'_>, &[u8]); 15] = [
        (extended(windows_key(press("pause", Mods::CTRL, ""), 3, 70, 3)), b""),
        // the keypad's 5 without Num Lock
        (windows_key(press("numpad_5", Mods::empty(), ""), 12, 76, 0), b"5"),
        (
            extended(windows_key(press("context_menu", Mods::empty(), ""), 93, 93, 0)),
            b"\x1b[29~",
        ),
        (windows_key(press("f3", Mods::SHIFT, ""), 114, 61, 0), b"\x1b[13;2~"),
        (windows_key(press("f3", Mods::ALT, ""), 114, 61, 0), b"\x1b[13;3~"),
        (windows_key(press("numpad_1", Mods::CTRL, "1"), 97, 79, 0), b"1"),
        (windows_key(press("numpad_1", Mods::ALT, "1"), 97, 79, b'1'), b"1"),
        (windows_key(press("numpad_add", Mods::CTRL, "+"), 107, 78, 0), b"+"),
        (
            extended(windows_key(press("numpad_enter", Mods::CTRL, ""), 13, 28, b'\n')),
            b"\r",
        ),
        (
            KeyInput {
                unshifted: Some('`'),
                consumed: Mods::SHIFT,
                ..windows_key(press("backquote", Mods::CTRL | Mods::SHIFT, "~"), 192, 41, 0)
            },
            b"\x1e",
        ),
        (windows_key(press("space", ctrl_alt, " "), 32, 57, 0), b"\x1b\0"),
        (windows_key(press("digit_1", ctrl_alt, "1"), 49, 2, 0), b"\x1b1"),
        (windows_key(press("slash", ctrl_alt, "/"), 191, 53, 0), b"\x1b\x1f"),
        (
            windows_key(press("bracket_right", ctrl_alt, "]"), 221, 27, 0),
            b"\x1b\x1d",
        ),
        // Ctrl+C after a dead key, whose accent the layout gives with the letter
        (windows_key(press("key_c", Mods::CTRL, "^c"), 67, 46, 3), b"\x03"),
    ];
    let fixture = recorder_with("\\033[?9001h", &win32_config())?;
    type_keys(&fixture, &keys)
}

#[test]
fn a_windows_key_goes_as_a_record_with_the_modifiers_that_its_record_keeps() -> TestResult {
    let none = Mods::empty();
    let keys: [(KeyInput<'_>, &[u8]); 10] = [
        (
            windows_key(press("escape", none, ""), 27, 1, 27),
            b"\x1b[27;1;27;1;0;1_",
        ),
        (
            windows_key(press("digit_0", none, "0"), 48, 11, b'0'),
            b"\x1b[48;11;48;1;0;1_",
        ),
        (
            windows_key(press("backquote", none, "`"), 192, 41, b'`'),
            b"\x1b[192;41;96;1;0;1_",
        ),
        (
            windows_key(press("space", Mods::CTRL, " "), 32, 57, b' '),
            b"\x1b[32;57;32;1;8;1_",
        ),
        (
            windows_key(press("digit_1", Mods::ALT, "1"), 49, 2, b'1'),
            b"\x1b[49;2;49;1;2;1_",
        ),
        (
            windows_key(press("numpad_1", none, "1"), 97, 79, b'1'),
            b"\x1b[97;79;49;1;32;1_",
        ),
        (
            windows_key(press("numpad_add", none, "+"), 107, 78, b'+'),
            b"\x1b[107;78;43;1;0;1_",
        ),
        // Alt with the operators and the Enter of the keypad, whose legacy bytes have no Alt
        (
            windows_key(press("numpad_add", Mods::ALT, "+"), 107, 78, b'+'),
            b"\x1b[107;78;43;1;2;1_",
        ),
        (
            extended(windows_key(press("numpad_enter", none, ""), 13, 28, b'\r')),
            b"\x1b[13;28;13;1;256;1_",
        ),
        (
            extended(windows_key(press("numpad_enter", Mods::ALT, ""), 13, 28, b'\r')),
            b"\x1b[13;28;13;1;258;1_",
        ),
    ];
    let fixture = recorder_with("\\033[?9001h", &win32_config())?;
    type_keys(&fixture, &keys)
}

#[test]
fn a_windows_release_goes_only_after_the_last_press_of_its_key_went_as_a_record() -> TestResult {
    let fixture = recorder_with("\\033[?9001h", &win32_config())?;
    let enter = windows_key(press("enter", Mods::empty(), ""), 13, 28, 13);
    let shift_enter = windows_key(press("enter", Mods::SHIFT, ""), 13, 28, 13);
    let c = windows_key(press("key_c", Mods::empty(), "c"), 67, 46, b'c');
    let enter_down: &[u8] = b"\x1b[13;28;13;1;0;1_";
    let enter_up: &[u8] = b"\x1b[13;28;13;0;0;1_";
    let c_down: &[u8] = b"\x1b[67;46;99;1;0;1_";
    let mut expected = Vec::new();
    let mut key = |input: KeyInput<'_>, bytes: &[u8]| -> TestResult {
        assert_eq!(fixture.pane.key(&input)?, !bytes.is_empty(), "{input:?}");
        expected.extend_from_slice(bytes);
        Ok(())
    };
    // the release of the first Enter is lost
    key(enter, enter_down)?;
    key(shift_enter, b"\x1b[27;2;13~")?;
    key(released(shift_enter), b"")?;
    // the reports of the focus leave the key down
    key(c, c_down)?;
    fixture.pane.focus(false)?;
    fixture.pane.focus(true)?;
    key(released(c), b"\x1b[67;46;99;0;0;1_")?;
    // a binding takes the next press
    key(released(c), b"")?;
    // an autorepeat that goes as bytes keeps the key down
    key(enter, enter_down)?;
    key(
        KeyInput {
            action: KeyAction::Repeat,
            ..shift_enter
        },
        b"\x1b[27;2;13~",
    )?;
    key(released(enter), enter_up)?;
    key(released(enter), b"")?;
    let got = received(&fixture, &expected);
    assert_eq!(String::from_utf8_lossy(&got), String::from_utf8_lossy(&expected));
    Ok(())
}

#[test]
fn a_pane_holds_each_key_that_its_program_saw_go_down_in_each_keyboard_mode() -> TestResult {
    let plain = |name, text, identity| KeyInput {
        identity: Some(identity),
        ..press(name, Mods::empty(), text)
    };
    let native = [
        windows_key(press("key_a", Mods::empty(), "a"), 65, 30, b'a'),
        windows_key(press("key_c", Mods::empty(), "c"), 67, 46, b'c'),
    ];
    let plain = [plain("key_a", "a", 38), plain("key_c", "c", 54)];
    let kitty = "\x1b[97u\x1b[99utyped\x1b[13u\x1b[97;1:2u\x1b[99;1:3u\x1b[97;1:3u";
    let records =
        "\x1b[65;30;97;1;0;1_\x1b[67;46;99;1;0;1_typed\r\x1b[65;30;97;1;0;1_\x1b[67;46;99;0;0;1_\x1b[65;30;97;0;0;1_";
    for (modes, config, [a, c], sent) in [
        ("", PaneConfig::new(SIZE), plain, "actyped\ra"),
        ("\\033[>11u", PaneConfig::new(SIZE), plain, kitty),
        ("\\033[?9001h", win32_config(), native, records),
    ] {
        let fixture = recorder_with(modes, &config)?;
        let pane = &fixture.pane;
        let composing = KeyInput {
            composing: true,
            identity: Some(7),
            ..plain[0]
        };
        // input that no key made, and a key that has no input for the program
        let enter = press("enter", Mods::empty(), "");
        pane.key(&a)?;
        pane.key(&c)?;
        pane.type_text("typed")?;
        pane.key(&enter)?;
        pane.key(&composing)?;
        pane.key(&KeyInput {
            action: KeyAction::Repeat,
            ..a
        })?;
        assert_eq!(
            [a, c, enter, composing].map(|key| pane.holds_key(&key)),
            [true, true, false, false],
            "{modes}"
        );
        pane.release_held(c.position())?;
        assert_eq!([a, c].map(|key| pane.holds_key(&key)), [true, false], "{modes}");
        pane.release_held(None)?;
        assert!(!pane.holds_key(&a), "{modes}");
        assert_eq!(String::from_utf8_lossy(&received(&fixture, sent.as_bytes())), sent);
    }
    Ok(())
}

#[test]
fn a_key_held_over_a_layout_change_repeats_and_goes_up_as_the_key_that_went_down() -> TestResult {
    let x = KeyInput {
        identity: Some(53),
        ..press("key_x", Mods::empty(), "x")
    };
    let che = KeyInput {
        identity: Some(53),
        ..press("key_x", Mods::empty(), "\u{447}")
    };
    let [native_x, native_che] = [(x, 88, Some(120)), (che, 88, Some(0x447))].map(|(key, virtual_key, character)| {
        let native = windows_key(key, virtual_key, 45, 0);
        KeyInput {
            win32: native.win32.map(|win32| Win32Key { character, ..win32 }),
            ..native
        }
    });
    let kitty = "\x1b[120u\x1b[120;1:2u\x1b[120;1:3u\x1b[1095::120u\x1b[1095::120;1:3u";
    let records = "\x1b[88;45;120;1;0;1_\x1b[88;45;120;1;0;1_\x1b[88;45;120;0;0;1_\
                   \x1b[88;45;1095;1;0;1_\x1b[88;45;1095;0;0;1_";
    for (modes, config, x, che, sent) in [
        ("", PaneConfig::new(SIZE), x, che, "xx\u{447}"),
        ("\\033[>15u", PaneConfig::new(SIZE), x, che, kitty),
        ("\\033[?9001h", win32_config(), native_x, native_che, records),
    ] {
        let fixture = recorder_with(modes, &config)?;
        let repeat = KeyInput {
            action: KeyAction::Repeat,
            ..che
        };
        for key in [x, repeat, released(che), che, released(che)] {
            fixture.pane.key(&key)?;
        }
        assert!(!fixture.pane.holds_key(&x), "{modes}");
        let got = received(&fixture, sent.as_bytes());
        assert_eq!(String::from_utf8_lossy(&got), sent, "{modes}");
    }
    Ok(())
}

#[test]
fn a_pane_knows_which_keys_have_input_and_sends_none_for_the_question() -> TestResult {
    let a = press("key_a", Mods::empty(), "a");
    let repeat = KeyInput {
        action: KeyAction::Repeat,
        ..a
    };
    let release = KeyInput {
        action: KeyAction::Release,
        ..a
    };
    let composing = KeyInput { composing: true, ..a };
    let shift = press("shift_left", Mods::SHIFT, "");
    let ctrl_c = press("key_c", Mods::CTRL, "c");
    let keys = [a, repeat, ctrl_c, release, composing, shift];
    for (modes, expected) in [
        ("", [true, true, true, false, false, false]),
        ("\\033[>11u", [true, true, true, true, false, true]),
    ] {
        let fixture = recorder(modes)?;
        assert_eq!(keys.map(|key| fixture.pane.encodes_key(&key)), expected, "{modes}");
        assert!(!fixture.pane.holds_key(&a), "{modes}");
        fixture.pane.type_text("end")?;
        assert_eq!(received(&fixture, b"end"), b"end", "{modes}");
    }
    Ok(())
}

#[test]
fn a_reset_keeps_the_console_hosts_requests() -> TestResult {
    let modes = "\\033[?9001h\\033[?1004h";
    let fixture = recorder_with(modes, &win32_config())?;
    fixture.pane.reset();
    let a = windows_key(press("key_a", Mods::empty(), "a"), 65, 30, b'a');
    assert!(fixture.pane.focus(true)?);
    assert!(fixture.pane.key(&a)?);
    let expected = b"\x1b[I\x1b[65;30;97;1;0;1_";
    assert_eq!(received(&fixture, expected), expected);

    // a request that the console host did not make stays off
    let records = recorder_with("\\033[?9001h", &win32_config())?;
    records.pane.reset();
    assert!(!records.pane.focus(true)?);
    assert!(records.pane.key(&a)?);
    let expected = b"\x1b[65;30;97;1;0;1_";
    assert_eq!(received(&records, expected), expected);

    // no console host: the program asked for the reports, and a reset ends them
    let program = recorder(modes)?;
    program.pane.reset();
    assert!(!program.pane.focus(true)?);
    Ok(())
}

#[test]
fn a_windows_key_keeps_its_legacy_bytes_where_no_console_host_asks() -> TestResult {
    let a = windows_key(press("key_a", Mods::empty(), "a"), 65, 30, b'a');
    let escape = windows_key(press("escape", Mods::empty(), ""), 27, 1, 27);
    let keys: [(KeyInput<'_>, &[u8]); 3] = [(a, b"a"), (released(a), b""), (escape, b"\x1b")];
    type_keys(&recorder_with("", &win32_config())?, &keys)?;
    let off = PaneConfig {
        win32_input: false,
        ..win32_config()
    };
    type_keys(&recorder_with("\\033[?9001h", &off)?, &keys)
}

#[test]
fn text_and_pastes_stay_plain_while_the_console_host_asks_for_records() -> TestResult {
    let fixture = recorder_with("\\033[?9001h", &win32_config())?;
    let pane = &fixture.pane;
    assert!(pane.type_text("é\x1b")?);
    let paste = pane.paste("ab", PasteSource::Clipboard, ClipboardLocation::Standard, false)?;
    assert_eq!(paste, Paste::Written);
    pane.send(b"\x1b[Z")?;
    let expected = "é\x1bab\x1b[Z".as_bytes();
    assert_eq!(received(&fixture, expected), expected);
    Ok(())
}

#[test]
fn the_mouse_reports_only_once_a_program_asks() -> TestResult {
    let quiet = recorder("")?;
    let click = MouseInput {
        action: MouseAction::Press,
        button: Some(MouseButton::Left),
        mods: Mods::empty(),
        // padding 4 px: cell (2, 1) of an 8x16 grid
        x: 4.0 + 8.0 * 2.0 + 1.0,
        y: 4.0 + 16.0 + 1.0,
    };
    assert!(!quiet.pane.mouse_tracking());
    assert!(!quiet.pane.mouse_requested());
    assert!(!quiet.pane.mouse(&click)?);

    let fixture = recorder("\\033[?1002h\\033[?1006h")?;
    assert!(fixture.pane.mouse_tracking());
    fixture.pane.set_padding(Padding {
        top: 4,
        bottom: 4,
        left: 4,
        right: 4,
    });
    let drag = MouseInput {
        action: MouseAction::Motion,
        x: click.x + 8.0,
        ..click
    };
    let release = MouseInput {
        action: MouseAction::Release,
        ..drag
    };
    let hover = MouseInput {
        action: MouseAction::Motion,
        button: None,
        x: drag.x + 8.0,
        ..click
    };
    assert!(fixture.pane.mouse(&click)?);
    assert!(fixture.pane.mouse(&drag)?, "button-event tracking reports a drag");
    assert!(fixture.pane.mouse(&release)?);
    assert!(!fixture.pane.mouse(&hover)?, "but not motion with no button held");
    let expected = b"\x1b[<0;3;2M\x1b[<32;4;2M\x1b[<0;4;2m";
    assert_eq!(received(&fixture, expected), expected);
    Ok(())
}

#[test]
fn the_pane_tells_what_the_program_asked_about_shift() -> TestResult {
    for (request, asked) in [("", None), ("\\033[>0s", Some(false)), ("\\033[>1s", Some(true))] {
        let fixture = recorder(&format!("\\033[?1000h{request}"))?;
        assert_eq!(fixture.pane.mouse_shift_capture(), asked, "{request:?}");
    }
    Ok(())
}

#[test]
fn the_extra_buttons_report_the_codes_ghostty_gives_them() -> TestResult {
    let fixture = recorder("\\033[?1000h\\033[?1006h")?;
    let at = |action, button| MouseInput {
        action,
        button: Some(button),
        mods: Mods::empty(),
        x: 8.0 * 2.0 + 1.0,
        y: 16.0 + 1.0,
    };
    assert!(fixture.pane.mouse(&at(MouseAction::Press, MouseButton::Seven))?);
    for button in [MouseButton::Eight, MouseButton::Nine] {
        assert!(fixture.pane.mouse(&at(MouseAction::Press, button))?);
        assert!(fixture.pane.mouse(&at(MouseAction::Release, button))?);
    }
    // Ghostty's encoder has no code for buttons ten and eleven
    for button in [MouseButton::Ten, MouseButton::Eleven] {
        assert!(!fixture.pane.mouse(&at(MouseAction::Press, button))?);
        assert!(!fixture.pane.mouse(&at(MouseAction::Release, button))?);
    }
    let expected = b"\x1b[<67;3;2M\x1b[<128;3;2M\x1b[<128;3;2m\x1b[<129;3;2M\x1b[<129;3;2m";
    assert_eq!(received(&fixture, expected), expected);
    Ok(())
}

/// A wheel turn of `rows` steps at cell (2, 1) of the unpadded 8x16 grid.
fn wheel(rows: isize) -> WheelInput {
    WheelInput {
        rows,
        columns: 0,
        mods: Mods::empty(),
        x: 8.0 * 2.0 + 1.0,
        y: 16.0 + 1.0,
    }
}

#[test]
fn a_wheel_step_is_reported_and_never_counts_as_a_held_button() -> TestResult {
    // button-event tracking: motion is reported only while a button is held
    let fixture = recorder("\\033[?1002h\\033[?1006h")?;
    assert_eq!(fixture.pane.wheel(&wheel(1))?, Wheel::Reported);
    assert_eq!(fixture.pane.wheel(&wheel(-2))?, Wheel::Reported);
    let sideways = WheelInput {
        rows: 0,
        columns: 1,
        ..wheel(0)
    };
    assert_eq!(fixture.pane.wheel(&sideways)?, Wheel::Reported);
    // a wheel button pressed through the plain mouse path is not held either
    let step = MouseInput {
        action: MouseAction::Press,
        button: Some(MouseButton::Four),
        mods: Mods::empty(),
        x: 17.0,
        y: 17.0,
    };
    assert!(fixture.pane.mouse(&step)?);
    let hover = MouseInput {
        action: MouseAction::Motion,
        button: None,
        x: 40.0,
        ..step
    };
    assert!(!fixture.pane.mouse(&hover)?, "a hover after wheel steps is no drag");
    let expected = b"\x1b[<64;3;2M\x1b[<65;3;2M\x1b[<65;3;2M\x1b[<66;3;2M\x1b[<64;3;2M";
    assert_eq!(received(&fixture, expected), expected);
    Ok(())
}

#[test]
fn the_wheel_sends_cursor_keys_on_the_alternate_screen_without_mouse_tracking() -> TestResult {
    let normal = recorder("\\033[?1049h")?;
    assert_eq!(normal.pane.wheel(&wheel(2))?, Wheel::CursorKeys);
    assert_eq!(normal.pane.wheel(&wheel(0))?, Wheel::Nothing);
    assert_eq!(normal.pane.wheel(&wheel(-1))?, Wheel::CursorKeys);
    assert_eq!(received(&normal, b"\x1b[A\x1b[A\x1b[B"), b"\x1b[A\x1b[A\x1b[B");

    let application = recorder("\\033[?1049h\\033[?1h")?;
    assert_eq!(application.pane.wheel(&wheel(-1))?, Wheel::CursorKeys);
    assert_eq!(received(&application, b"\x1bOB"), b"\x1bOB");

    // alternate scroll off (mode 1007 reset): the viewport scrolls instead
    let off = recorder("\\033[?1049h\\033[?1007l")?;
    assert_eq!(off.pane.wheel(&wheel(1))?, Wheel::Scrolled);
    Ok(())
}

#[test]
fn the_wheel_scrolls_the_viewport_when_no_program_takes_it() -> TestResult {
    let fixture = spawn("for i in $(seq 1 40); do printf 'row %s\\r\\n' $i; done; printf end; exec sleep 30")?;
    let pane = &fixture.pane;
    wait_text(pane, "end");
    assert_eq!(pane.wheel(&wheel(3))?, Wheel::Scrolled);
    let scrolled = pane.read_text(TextRegion::Viewport)?;
    assert!(
        scrolled.starts_with("row 15\n") && scrolled.ends_with("row 38"),
        "{scrolled}"
    );
    assert_eq!(pane.wheel(&wheel(-3))?, Wheel::Scrolled);
    assert!(pane.read_text(TextRegion::Viewport)?.ends_with("row 40\nend"));
    Ok(())
}

#[test]
fn mouse_reporting_off_keeps_the_mouse_from_programs() -> TestResult {
    let fixture = recorder("\\033[?1000h\\033[?1006h")?;
    let pane = &fixture.pane;
    pane.set_mouse_reporting(false);
    assert!(!pane.mouse_tracking());
    assert!(pane.mouse_requested(), "the program still has its mouse mode on");
    let click = MouseInput {
        action: MouseAction::Press,
        button: Some(MouseButton::Left),
        mods: Mods::empty(),
        x: 1.0,
        y: 1.0,
    };
    assert!(!pane.mouse(&click)?);
    assert_eq!(pane.wheel(&wheel(1))?, Wheel::Scrolled);
    pane.set_mouse_reporting(true);
    assert!(pane.mouse_tracking());
    assert!(pane.mouse(&click)?);
    assert_eq!(received(&fixture, b"\x1b[<0;1;1M"), b"\x1b[<0;1;1M");
    Ok(())
}

/// A recorder with 40 rows of scrollback above `ready`, scrolled to the top with a selection made.
fn scrolled_back() -> TestResult<Fixture> {
    scrolled_back_with("")
}

/// [`scrolled_back`], for a program that asks for `modes`.
fn scrolled_back_with(modes: &str) -> TestResult<Fixture> {
    let fixture = spawn(&format!(
        "for i in $(seq 1 40); do printf 'row %s\\r\\n' $i; done; stty raw -echo; printf '{modes}ready'; \
         exec cat > \"$DIR/in\"",
    ))?;
    wait_text(&fixture.pane, "ready");
    back(&fixture.pane)?;
    Ok(fixture)
}

/// Scroll to the top and select a word there.
fn back(pane: &ngterm_term::Pane) -> TestResult {
    pane.scroll(Scroll::Top);
    assert!(pane.read_text(TextRegion::Viewport)?.starts_with("row 1\n"));
    assert!(pane.select_word(GridPoint::viewport(0, 0))?);
    Ok(())
}

fn at_bottom(pane: &ngterm_term::Pane) -> TestResult<bool> {
    Ok(pane.read_text(TextRegion::Viewport)?.ends_with("ready"))
}

#[test]
fn typing_scrolls_to_the_bottom_and_clears_the_selection() -> TestResult {
    let fixture = scrolled_back()?;
    let pane = &fixture.pane;
    // a lone modifier sends nothing and changes nothing
    assert!(!pane.key(&press("shift_left", Mods::SHIFT, ""))?);
    assert!(!at_bottom(pane)? && pane.selection().is_some());
    assert!(pane.key(&press("key_a", Mods::empty(), "a"))?);
    assert!(at_bottom(pane)?);
    assert_eq!(pane.selection(), None);

    // both off: typing leaves the viewport and the selection, except that Escape clears the selection
    back(pane)?;
    pane.set_typing(Typing {
        scroll_to_bottom: false,
        clear_selection: false,
    });
    assert!(pane.key(&press("key_b", Mods::empty(), "b"))?);
    assert!(!at_bottom(pane)? && pane.selection().is_some());
    assert!(pane.key(&press("escape", Mods::empty(), ""))?);
    assert!(!at_bottom(pane)?);
    assert_eq!(pane.selection(), None);
    assert_eq!(received(&fixture, b"ab\x1b"), b"ab\x1b");
    Ok(())
}

#[test]
fn a_windows_release_counts_as_typing_only_after_its_press_went_to_the_program() -> TestResult {
    let script = "for i in $(seq 1 40); do printf 'row %s\\r\\n' $i; done; stty raw -echo; \
                  printf '\\033[?9001hready'; exec cat > \"$DIR/in\"";
    let fixture = spawn_with(script, &win32_config())?;
    let pane = &fixture.pane;
    wait_text(pane, "ready");
    let c = windows_key(press("key_c", Mods::empty(), "c"), 67, 46, b'c');
    back(pane)?;
    // a binding took the press, and its modifiers went up first
    assert!(!pane.key(&released(c))?);
    assert!(!at_bottom(pane)? && pane.selection().is_some());

    assert!(pane.key(&c)?);
    back(pane)?;
    let shift = windows_key(press("shift_left", Mods::SHIFT, ""), 16, 42, 0);
    assert!(pane.key(&shift)? && pane.key(&released(shift))?);
    assert!(!at_bottom(pane)? && pane.selection().is_some());
    assert!(pane.key(&released(c))?);
    assert!(at_bottom(pane)?);
    assert_eq!(pane.selection(), None);
    Ok(())
}

#[test]
fn a_press_that_ends_without_its_real_release_is_no_typing() -> TestResult {
    let fixture = scrolled_back_with("\\033[>11u")?;
    let pane = &fixture.pane;
    for (key, text) in [("key_a", "a"), ("escape", "")] {
        let key = KeyInput {
            identity: Some(9),
            ..press(key, Mods::empty(), text)
        };
        assert!(pane.key(&key)?);
        back(pane)?;
        pane.release_held(None)?;
        assert!(!at_bottom(pane)? && pane.selection().is_some(), "{key:?}");
    }
    let sent = b"\x1b[97u\x1b[97;1:3u\x1b[27u\x1b[27;1:3u";
    assert_eq!(received(&fixture, sent), sent);
    Ok(())
}

#[test]
fn a_paste_and_a_binding_s_text_always_scroll_to_the_bottom() -> TestResult {
    let fixture = scrolled_back()?;
    let pane = &fixture.pane;
    pane.set_typing(Typing {
        scroll_to_bottom: false,
        clear_selection: false,
    });
    let pasted = pane.paste("p", PasteSource::Clipboard, ClipboardLocation::Standard, false)?;
    assert_eq!(pasted, Paste::Written);
    assert!(at_bottom(pane)?);
    // an unsafe paste writes nothing and stays put
    back(pane)?;
    let refused = pane.paste("x\ny", PasteSource::Clipboard, ClipboardLocation::Standard, false)?;
    assert_eq!(refused, Paste::Unsafe);
    assert!(!at_bottom(pane)?);
    pane.send(b"\x1b[A")?;
    assert!(at_bottom(pane)?);
    assert_eq!(received(&fixture, b"p\x1b[A"), b"p\x1b[A");
    Ok(())
}

#[test]
fn focus_reports_only_in_focus_reporting_mode() -> TestResult {
    let quiet = recorder("")?;
    assert!(!quiet.pane.focus(true)?);
    let fixture = recorder("\\033[?1004h")?;
    assert!(fixture.pane.focus(true)?);
    assert!(fixture.pane.focus(false)?);
    assert_eq!(received(&fixture, b"\x1b[I\x1b[O"), b"\x1b[I\x1b[O");
    Ok(())
}

#[test]
fn a_bracketed_paste_is_wrapped_and_a_plain_one_needs_consent_for_newlines() -> TestResult {
    let plain = recorder("")?;
    let paste = |fixture: &Fixture, text: &str, allow| {
        fixture
            .pane
            .paste(text, PasteSource::Clipboard, ClipboardLocation::Standard, allow)
    };
    assert_eq!(paste(&plain, "echo hi", false)?, Paste::Written);
    assert_eq!(paste(&plain, "ls\nrm -rf x", false)?, Paste::Unsafe);
    assert_eq!(paste(&plain, "", false)?, Paste::Empty);
    assert_eq!(paste(&plain, "ls\nrm", true)?, Paste::Written);
    assert_eq!(received(&plain, b"echo hils\rrm"), b"echo hils\rrm");

    let bracketed = recorder("\\033[?2004h")?;
    assert_eq!(paste(&bracketed, "a\nb\x1bc", false)?, Paste::Written);
    let expected = b"\x1b[200~a\nb c\x1b[201~";
    assert_eq!(received(&bracketed, expected), expected);
    Ok(())
}

#[test]
fn a_large_paste_arrives_whole_and_in_order() -> TestResult {
    let fixture = recorder("\\033[?2004h")?;
    let text = (0..20_000).fold(String::new(), |mut text, line| {
        let _ = writeln!(text, "line {line}");
        text
    });
    assert!(text.len() > 100_000);
    let outcome = fixture
        .pane
        .paste(&text, PasteSource::Text, ClipboardLocation::Standard, false)?;
    assert_eq!(outcome, Paste::Written);
    let expected = [b"\x1b[200~".as_slice(), text.as_bytes(), b"\x1b[201~"].concat();
    assert_eq!(received(&fixture, &expected), expected);
    Ok(())
}

#[test]
fn input_to_a_closed_pane_fails() -> TestResult {
    let fixture = spawn("exit 0")?;
    support::wait_events(&fixture.pane, |events| {
        events
            .iter()
            .any(|event| matches!(event, ngterm_term::PaneEvent::Exited(_)))
    });
    let deadline = std::time::Instant::now() + support::DEADLINE;
    // the writer notices the closed pty on its next write
    loop {
        match fixture.pane.key(&press("key_a", Mods::empty(), "a")) {
            Err(PaneError::Closed) => return Ok(()),
            Ok(_) => {}
            Err(err) => return Err(err.into()),
        }
        assert!(std::time::Instant::now() < deadline, "input was never refused");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}
