//! Input-method refusals and focus handoff at the terminal owner boundary.

use gpui_kit::{AppContext as _, Keystroke, TestAppContext};

use super::super::input::{KeyStroke, NativeKey, Source, win32_key, xkb_keycode};
use super::super::input_tests::holder;
use super::super::surface::tests::{ECHO, Fixture, config};
use super::super::tests::run_queued;
use super::super::{Terminal, TerminalConfig, TerminalSpec, ViewRole};
use super::*;
use ngterm_term::{GridPoint, GridSize, PaneConfig};

#[gpui_kit::test]
fn an_unstarted_view_refuses_keys_and_has_no_candidate_rectangle(cx: &mut TestAppContext) {
    let terminal =
        cx.new(|cx| Terminal::gated(TerminalSpec::default(), TerminalConfig::default(), Box::new(|| {}), cx));
    let (view, cx) = cx.add_window_view(|_, cx| TerminalView::new(&terminal, ViewRole::Viewer, cx));
    let stroke = KeyStroke::new(
        &Keystroke::parse("a").unwrap().with_simulated_ime(),
        &Source::Keystroke,
        false,
    );
    cx.update(|window, cx| {
        assert!(!key_down(&stroke, window, cx));
        assert!(typing_surface(window, cx).is_none());
        view.update(cx, |view, cx| {
            assert!(!view.key_down(&stroke, window, cx));
            view.key_up(
                &KeyUpEvent {
                    keystroke: Keystroke::parse("a").unwrap(),
                },
                window,
                cx,
            );
            assert_eq!(view.text_for_range(0..1, &mut None, window, cx), None);
            assert_eq!(view.character_index_for_point(point(px(1.), px(1.)), window, cx), None);
            assert_eq!(view.bounds_for_range(0..0, Fixture::bounds(), window, cx), None);
            view.replace_text_in_range(None, "lost", window, cx);
            assert_eq!(view.release_focus_reports(), None);
        });
    });
    assert_eq!(view.read_with(cx, |view, _| view.shared.preedit()), None);
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn empty_and_readonly_ime_commits_end_preedit_without_typing(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, ECHO, "");
    let view = f.view.clone();
    f.shared().set_preedit(Some("discard".into()));
    f.cx.update(|window, cx| view.update(cx, |view, cx| view.replace_text_in_range(None, "", window, cx)));
    assert_eq!(f.shared().preedit(), None);
    assert!(f.perform("toggle_readonly"));
    f.shared().set_preedit(Some("discard".into()));
    f.cx.update(|window, cx| view.update(cx, |view, cx| view.replace_text_in_range(None, "blocked", window, cx)));
    assert_eq!(f.shared().preedit(), None);
    assert!(f.perform("toggle_readonly"));
    f.cx.update(|window, cx| view.update(cx, |view, cx| view.replace_text_in_range(None, "barrier", window, cx)));
    f.wait("barrier");
    assert!(!f.text().contains("blocked") && !f.text().contains("discard"));
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn candidate_rectangle_tracks_the_cursor_with_nonzero_element_origin(cx: &mut TestAppContext) {
    let f = Fixture::new(cx, "printf 'ready'; exec cat", "");
    let view = f.view.clone();
    let bounds = Bounds::new(point(px(100.), px(200.)), size(px(640.), px(480.)));
    let rectangle =
        f.cx.update(|window, cx| view.update(cx, |view, cx| view.bounds_for_range(0..0, bounds, window, cx)));
    #[cfg(target_os = "linux")]
    let expected = Bounds::new(point(px(157.), px(202.)), size(px(1.), px(21.)));
    #[cfg(any(target_os = "macos", windows))]
    let expected = Bounds::new(point(px(152.), px(202.)), size(px(10.), px(21.)));
    assert_eq!(rectangle, Some(expected));
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn cursor_hiding_changes_with_mouse_configuration(cx: &mut TestAppContext) {
    let f = Fixture::new(cx, ECHO, "mouse-hide-while-typing = true\n");
    assert_eq!(f.cx.update(|_, cx| cx.cursor_hide_mode()), CursorHideMode::OnTyping);
    f.terminal.update(f.cx, |terminal, cx| {
        terminal.set_config(config("mouse-hide-while-typing = false\n"), cx);
    });
    f.cx.run_until_parked();
    assert_eq!(f.cx.update(|_, cx| cx.cursor_hide_mode()), CursorHideMode::Never);
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn candidate_rectangle_follows_surface_scale_and_enlarged_font_metrics(cx: &mut TestAppContext) {
    let f = Fixture::new(cx, "printf 'ready'; exec cat", "font-size = 24\n");
    let view = f.view.clone();
    let element = Bounds::new(point(px(100.25), px(200.25)), size(px(640.), px(480.)));
    // Fixed expectations from the test face: its doubled font uses 19x42, 24x52 and 38x83
    // device-pixel cells. Font growth remains in those metrics; surface scale alone is divided out.
    #[cfg(target_os = "linux")]
    let cases = [
        (1.0, (206., 202., 1., 43.)),
        (1.25, (208., 202., 1., 43.)),
        (2.0, (207., 202., 1., 43.)),
    ];
    // AppKit keeps the cell. Windows anchors its caret at this full cell's left edge, vertical middle.
    #[cfg(any(target_os = "macos", windows))]
    let cases = [
        (1.0, (197.25, 202.25, 19., 42.)),
        (1.25, (198.65, 202.65, 19.2, 41.6)),
        (2.0, (197.75, 202.75, 19., 41.5)),
    ];
    for (scale, (x, y, width, height)) in cases {
        f.cx.simulate_scale_factor_change(scale);
        f.cx.run_until_parked();
        let expected = Bounds::new(point(px(x), px(y)), size(px(width), px(height)));
        for preedit in ["", "に", "日本"] {
            let rectangle = f.cx.update(|window, cx| {
                view.update(cx, |view, cx| {
                    view.replace_and_mark_text_in_range(None, preedit, None, window, cx);
                    view.bounds_for_range(0..preedit.encode_utf16().count(), element, window, cx)
                })
            });
            assert_eq!(rectangle, Some(expected), "scale {scale}, preedit {preedit}");
        }
    }
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn committed_text_is_typed_not_pasted_under_bracketed_paste(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, "stty raw -echo; printf '\\033[?2004hready\\r\\n'; exec cat -v", "");
    let view = f.view.clone();
    for text in ["t", "yped", "-ok"] {
        f.cx.update(|window, cx| view.update(cx, |view, cx| view.replace_text_in_range(None, text, window, cx)));
    }
    f.wait("ok");
    assert!(f.text().contains("typed-ok"), "{}", f.text());
    assert!(!f.text().contains("^["), "{}", f.text());
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn committed_text_keeps_the_selection_when_typing_does_not_clear_it(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, "printf 'ready'; exec cat", "selection-clear-on-typing = false\n");
    let view = f.view.clone();
    f.pane()
        .select(GridPoint::viewport(0, 0), GridPoint::viewport(4, 0), false)
        .unwrap();
    f.cx.update(|window, cx| view.update(cx, |view, cx| view.replace_text_in_range(None, "kept", window, cx)));
    f.wait("kept");
    assert_eq!(f.selection().as_deref(), Some("ready"));
    f.configure("selection-clear-on-typing = true\n");
    f.cx.update(|window, cx| view.update(cx, |view, cx| view.replace_text_in_range(None, "gone", window, cx)));
    f.wait("gone");
    assert_eq!(f.selection(), None);
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn committed_text_runs_the_key_hold_instead_of_reaching_the_program(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, "printf 'ready'; exec cat", "");
    let view = f.view.clone();
    let held = Rc::new(std::cell::Cell::new(0));
    let count = Rc::clone(&held);
    f.shared().hold_keys(Some(Rc::new(move || count.set(count.get() + 1))));
    f.cx.update(|window, cx| view.update(cx, |view, cx| view.replace_text_in_range(None, "held", window, cx)));
    assert_eq!(held.get(), 1);
    f.shared().set_readonly(true);
    f.cx.update(|window, cx| view.update(cx, |view, cx| view.replace_text_in_range(None, "held", window, cx)));
    assert_eq!(held.get(), 2);
    f.shared().set_readonly(false);
    f.shared().hold_keys(None);
    f.cx.update(|window, cx| view.update(cx, |view, cx| view.replace_text_in_range(None, "barrier", window, cx)));
    f.wait("barrier");
    assert!(!f.text().contains("held"), "{}", f.text());
    assert_eq!(held.get(), 2);
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn text_system_input_reports_other_and_empty_input_reports_nothing(cx: &mut TestAppContext) {
    let f = Fixture::new(cx, ECHO, "");
    let view = f.view.clone();
    for text in ["", "dictated\ntext"] {
        f.cx.update(|window, cx| view.update(cx, |view, cx| view.replace_text_in_range(None, text, window, cx)));
    }
    let keys: Vec<_> = f
        .events
        .borrow()
        .iter()
        .filter_map(|event| match event {
            super::super::TerminalEvent::Keystroke(key) => Some(*key),
            _ => None,
        })
        .collect();
    assert_eq!(keys, [ngterm_core::model::StatusKeystroke::Other]);
}

/// What the program of a pane asks for to get the releases of keys, and how its pane sends them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Keys {
    /// As behind Windows' console host.
    Records,
    Kitty,
    /// It gets no releases.
    Legacy,
}

/// A pane that takes the keys of a Windows keyboard as records, as behind Windows' console host.
fn windows_pane<'a>(cx: &'a mut TestAppContext, extra: &str) -> Fixture<'a> {
    pane_with(cx, Keys::Records, "", extra)
}

/// A pane whose program asks for `keys` and the DEC private modes `modes`, and shows each byte that it reads.
fn pane_with<'a>(cx: &'a mut TestAppContext, keys: Keys, modes: &str, extra: &str) -> Fixture<'a> {
    let asks = match keys {
        Keys::Records => "\\033[?9001h",
        Keys::Kitty => "\\033[>11u",
        Keys::Legacy => "",
    };
    let script = format!("stty raw -echo; printf '{asks}{modes}ready\\r\\n'; exec cat -v");
    let adapt: fn(PaneConfig) -> PaneConfig = match keys {
        Keys::Records => |config| PaneConfig {
            legacy_keys: true,
            win32_input: true,
            ..config
        },
        Keys::Kitty | Keys::Legacy => |config| PaneConfig {
            legacy_keys: false,
            win32_input: false,
            ..config
        },
    };
    let mut f = Fixture::with_pane(cx, TerminalSpec::default(), &script, extra, adapt);
    f.windows_keys = keys == Keys::Records;
    f
}

/// The letter `key` of a Windows keyboard, with Ctrl held or not.
fn windows_letter(key: char, ctrl: bool, release: bool) -> KeyStroke {
    let (scan_code, code) = match key {
        'a' => (30, "KeyA"),
        'c' => (46, "KeyC"),
        _ => (45, "KeyX"),
    };
    let virtual_key = u16::try_from(u32::from(key.to_ascii_uppercase())).unwrap();
    let typed = if ctrl {
        char::from_u32(u32::from(key) & 0x1f).unwrap()
    } else {
        key
    };
    let modifiers = gpui_kit::Modifiers {
        control: ctrl,
        ..gpui_kit::Modifiers::default()
    };
    let native = NativeKey {
        keycode: xkb_keycode(code).unwrap(),
        modifiers,
        text: key.into(),
        unshifted: Some(key),
        ascii_layout: true,
        win32: win32_key(virtual_key, scan_code, &typed.to_string()),
        ..NativeKey::default()
    };
    let keystroke = Keystroke {
        modifiers,
        key: key.into(),
        key_char: None,
    };
    KeyStroke::new(&keystroke, &Source::Native(native), release)
}

/// [`windows_letter`], or the same key of another system.
fn letter(f: &Fixture<'_>, key: char, ctrl: bool, release: bool) -> KeyStroke {
    let mut stroke = windows_letter(key, ctrl, release);
    stroke.win32 = stroke.win32.filter(|_| f.windows_keys);
    stroke
}

/// Presses (`true`) and releases each key, in order.
fn drive(f: &mut Fixture<'_>, keys: &[(char, bool, bool)]) {
    let view = f.view.clone();
    for (key, ctrl, down) in keys {
        let stroke = letter(f, *key, *ctrl, !down);
        f.cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                if *down {
                    assert!(view.key_down(&stroke, window, cx));
                } else {
                    view.release(&stroke);
                }
            });
        });
    }
}

/// The program got exactly `expected` after `ready`.
fn assert_got(f: &mut Fixture<'_>, expected: &str) {
    let got = |f: &Fixture<'_>| f.text().replace('\n', "").replacen("ready", "", 1);
    f.settle(|f| got(f).len() >= expected.len());
    assert_eq!(got(f), expected);
}

/// What the program reads of `strokes` where it asked for `keys`.
fn read_as(keys: Keys, strokes: &[(char, bool, bool)]) -> String {
    let read = |(key, ctrl, down): &(char, bool, bool)| match keys {
        Keys::Records => {
            let native = windows_letter(*key, *ctrl, !down).win32.unwrap();
            let character = if *ctrl { u32::from(*key) & 0x1f } else { u32::from(*key) };
            let (code, scan_code) = (native.virtual_key, native.scan_code);
            let state = if *ctrl { 8 } else { 0 };
            format!("^[[{code};{scan_code};{character};{};{state};1_", u8::from(*down))
        }
        Keys::Kitty => {
            let modifiers = match (ctrl, down) {
                (false, true) => "",
                (false, false) => ";1:3",
                (true, true) => ";5",
                (true, false) => ";5:3",
            };
            format!("^[[{}{modifiers}u", u32::from(*key))
        }
        Keys::Legacy => unreachable!("the bytes of a key do not show its release"),
    };
    strokes.iter().map(read).collect()
}

const CTRL_A_DOWN: &str = "^[[65;30;1;1;8;1_";
const A_DOWN: &str = "^[[65;30;97;1;0;1_";
const A_UP: &str = "^[[65;30;97;0;0;1_";
const X_DOWN: &str = "^[[88;45;120;1;0;1_";
const X_UP: &str = "^[[88;45;120;0;0;1_";

/// Ctrl+A, where Ctrl goes up before A.
const LEADER: [(char, bool, bool); 2] = [('a', true, true), ('a', false, false)];
const C: [(char, bool, bool); 2] = [('c', false, true), ('c', false, false)];
const X: [(char, bool, bool); 2] = [('x', false, true), ('x', false, false)];

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_sequence_sends_the_keys_and_the_releases_only_when_it_breaks(cx: &mut TestAppContext) {
    for keys in [Keys::Records, Keys::Kitty] {
        let mut f = pane_with(cx, keys, "", "keybind = ctrl+a>c=copy_to_clipboard\n");
        let broken = [LEADER, X].concat();
        drive(&mut f, &LEADER);
        assert_got(&mut f, "");
        drive(&mut f, &X);
        assert_got(&mut f, &read_as(keys, &broken));
        f.pane()
            .select(GridPoint::viewport(0, 0), GridPoint::viewport(4, 0), false)
            .unwrap();
        drive(&mut f, &[LEADER, C].concat());
        assert_eq!(f.selection().as_deref(), Some("ready"));
        drive(&mut f, &broken);
        assert_got(&mut f, &read_as(keys, &broken.repeat(2)));
    }
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_key_that_ended_a_sequence_goes_up_after_its_later_presses(cx: &mut TestAppContext) {
    for keys in [Keys::Records, Keys::Kitty] {
        let binds = "keybind = ctrl+a>c=copy_to_clipboard\nkeybind = ctrl+a>ctrl+a=copy_to_clipboard\n";
        let mut f = pane_with(cx, keys, "", binds);
        drive(&mut f, &[LEADER, C, C].concat());
        assert_got(&mut f, &read_as(keys, &C));
        // Ctrl stays down here, so each release has the chord of its press
        let ctrl_a = [('a', true, true), ('a', true, false)];
        drive(&mut f, &[ctrl_a, ctrl_a, ctrl_a, X].concat());
        assert_got(&mut f, &read_as(keys, &[C, ctrl_a, X].concat()));
    }
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_leader_held_into_its_autorepeat_goes_up_at_its_release(cx: &mut TestAppContext) {
    let mut f = windows_pane(cx, "keybind = ctrl+a>c=copy_to_clipboard\n");
    let [leader_down, leader_up] = LEADER;
    // the first autorepeat breaks the sequence, and the second starts it again
    let hold_leader = |f: &mut Fixture<'_>| {
        drive(f, &[leader_down]);
        repeat(f, 'a', true);
        repeat(f, 'a', true);
        drive(f, &[leader_up]);
    };
    let sent = [CTRL_A_DOWN, CTRL_A_DOWN, A_UP].concat();
    hold_leader(&mut f);
    assert_got(&mut f, &sent);
    drive(&mut f, &C);
    assert_got(&mut f, &sent);
    hold_leader(&mut f);
    drive(&mut f, &X);
    assert_got(&mut f, &[&sent, &sent, X_DOWN, X_UP].concat());
}

/// A pane of a Windows origin whose attach client reads key records, on a viewer that has no Windows key data.
#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_waiting_key_of_a_viewer_goes_to_the_origin_with_its_release_or_not_at_all(cx: &mut TestAppContext) {
    use ngterm_core::attach_bridge::{Envelope, Message, VERSION, keys::frames, text::TextChannel};
    let announced: String = [Message::Hello, Message::KeyRecords(true)]
        .map(|message| {
            let envelope = Envelope {
                version: VERSION,
                nonce: "connection".into(),
                message,
            };
            String::from_utf8(envelope.encode()).unwrap()
        })
        .concat();
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("in");
    let mut f = Fixture::with_pane(
        cx,
        TerminalSpec::default(),
        &format!(
            "stty raw -echo; printf '%s' '{announced}'; printf 'ready\\r\\n'; exec cat > '{}'",
            input.display()
        ),
        "keybind = ctrl+a>c=copy_to_clipboard\n",
        |config| PaneConfig {
            legacy_keys: true,
            attach_bridge: Some("connection".into()),
            native_win32_keys: false,
            ..config
        },
    );
    f.wait("ready");
    let view = f.view.clone();
    let mut type_keys = |keys: &[(char, bool, bool)]| {
        for (key, ctrl, down) in keys {
            let mut stroke = windows_letter(*key, *ctrl, !down);
            stroke.win32 = None;
            f.cx.update(|window, cx| {
                view.update(cx, |view, cx| {
                    if *down {
                        assert!(view.key_down(&stroke, window, cx));
                    } else {
                        view.release(&stroke);
                    }
                });
            });
        }
    };
    type_keys(&[LEADER, C, LEADER, X].concat());
    let records = [CTRL_A_DOWN, A_UP, X_DOWN, X_UP].concat().replace("^[", "\x1b");
    let sent = frames(&TextChannel::new("connection"), records.as_bytes()).unwrap();
    f.settle(|_| std::fs::read(&input).is_ok_and(|got| got.len() >= sent.len()));
    assert_eq!(std::fs::read(&input).unwrap(), sent);
}

#[gpui_kit::test]
fn a_program_on_an_origin_gets_no_key_records(cx: &mut TestAppContext) {
    const SIZE: GridSize = GridSize {
        cols: 80,
        rows: 24,
        cell_width: 10,
        cell_height: 20,
    };
    for (remote_host, records) in [(None, true), (Some("box".to_owned()), false)] {
        let spec = TerminalSpec {
            remote_host,
            ..TerminalSpec::default()
        };
        let terminal = cx.new(|cx| Terminal::gated(spec, TerminalConfig::default(), Box::new(|| {}), cx));
        let windows = PaneConfig {
            win32_input: true,
            ..PaneConfig::new(SIZE)
        };
        let config = terminal.read_with(cx, |terminal, _| terminal.shared().pane_config(windows));
        assert_eq!(config.win32_input, records);
    }
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_key_held_into_read_only_mode_still_goes_up_and_no_other_key_goes(cx: &mut TestAppContext) {
    let [a_down, a_up] = A;
    for keys in [Keys::Records, Keys::Kitty] {
        let mut f = pane_with(cx, keys, "", "");
        focus(&mut f);
        drive(&mut f, &[a_down]);
        f.shared().set_readonly(true);
        drive(&mut f, &[&[a_up], C.as_slice()].concat());
        assert_got(&mut f, &read_as(keys, &A));
        f.shared().set_readonly(false);
        // no late release of a key that is up
        leave(&mut f);
        focus(&mut f);
        drive(&mut f, &X);
        assert_got(&mut f, &read_as(keys, &[A, X].concat()));
    }
}

/// An autorepeat of the letter `key`.
fn repeat(f: &mut Fixture<'_>, key: char, ctrl: bool) {
    let mut stroke = letter(f, key, ctrl, false);
    stroke.action = KeyAction::Repeat;
    let view = f.view.clone();
    assert!(f.cx.update(|window, cx| view.update(cx, |view, cx| view.key_down(&stroke, window, cx))));
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn the_key_that_gives_a_question_back_sends_no_record_and_its_next_press_goes_up_too(cx: &mut TestAppContext) {
    let mut f = windows_pane(cx, "");
    let handed_back = Rc::default();
    let hold = holder(&f.shared(), &handed_back);
    let (down, up) = (('a', false, true), ('a', false, false));
    hold();
    drive(&mut f, &[down]);
    repeat(&mut f, 'a', false);
    drive(&mut f, &[up]);
    assert_eq!(handed_back.get(), 1);
    drive(&mut f, &[down, up]);
    hold();
    // the release after the first press went elsewhere
    drive(&mut f, &[down, down, up]);
    assert_eq!(handed_back.get(), 2);
    drive(&mut f, &X);
    assert_got(&mut f, &[A_DOWN, A_UP, A_DOWN, A_UP, X_DOWN, X_UP].concat());
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_key_held_from_before_a_question_goes_up_whichever_key_gives_the_question_back(cx: &mut TestAppContext) {
    let ([a_down, a_up], [c_down, c_up]) = (A, C);
    for keys in [Keys::Records, Keys::Kitty] {
        let mut f = pane_with(cx, keys, "", "");
        let handed_back = Rc::default();
        let hold = holder(&f.shared(), &handed_back);
        drive(&mut f, &[a_down]);
        hold();
        drive(&mut f, &[c_down, a_up, c_up]);
        assert_eq!(handed_back.get(), 1);
        drive(&mut f, &[a_down]);
        hold();
        repeat(&mut f, 'a', false);
        assert_eq!(handed_back.get(), 2, "its own autorepeat");
        drive(&mut f, &[a_up]);
        drive(&mut f, &X);
        assert_got(&mut f, &read_as(keys, &[A, A, X].concat()));
    }
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_sequence_that_ends_in_a_question_sends_only_the_release_of_a_key_that_the_program_holds(cx: &mut TestAppContext) {
    let mut f = windows_pane(cx, "keybind = ctrl+a>c=copy_to_clipboard\n");
    let handed_back = Rc::default();
    let hold = holder(&f.shared(), &handed_back);
    let [leader_down, leader_up] = LEADER;
    let [x_down, x_up] = X;
    for (count, keys) in (1..).zip([
        [leader_down, leader_up, x_down, x_up],
        [leader_down, x_down, leader_up, x_up],
    ]) {
        hold();
        drive(&mut f, &keys);
        assert_eq!(handed_back.get(), count);
    }
    drive(&mut f, &X);
    assert_got(&mut f, &[X_DOWN, X_UP].concat());

    // the first autorepeat gives the program the leader, and the second starts the sequence again
    drive(&mut f, &[leader_down]);
    repeat(&mut f, 'a', true);
    repeat(&mut f, 'a', true);
    hold();
    drive(&mut f, &[x_down, leader_up, x_up]);
    assert_eq!(handed_back.get(), 3);
    drive(&mut f, &X);
    let sent = [X_DOWN, X_UP, CTRL_A_DOWN, CTRL_A_DOWN, A_UP, X_DOWN, X_UP];
    assert_got(&mut f, &sent.concat());
}

/// The view gets the keyboard of the active window.
fn focus(f: &mut Fixture<'_>) {
    let view = f.view.clone();
    f.cx.update(|window, cx| {
        window.activate_window();
        let focus = view.read(cx).focus.clone();
        window.focus(&focus, cx);
    });
    f.cx.run_until_parked();
}

/// Another part of the window gets the keyboard.
fn leave(f: &mut Fixture<'_>) {
    f.cx.update(Window::blur);
    f.cx.run_until_parked();
}

const A: [(char, bool, bool); 2] = [('a', false, true), ('a', false, false)];

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_key_goes_up_once_when_the_view_loses_the_keyboard(cx: &mut TestAppContext) {
    let [a_down, a_up] = A;
    for (keys, readonly) in [
        (Keys::Records, false),
        (Keys::Records, true),
        (Keys::Kitty, false),
        (Keys::Kitty, true),
    ] {
        let mut f = pane_with(cx, keys, "", "");
        focus(&mut f);
        drive(&mut f, &[a_down]);
        f.shared().set_readonly(readonly);
        if readonly {
            f.cx.deactivate_window();
        } else {
            leave(&mut f);
        }
        assert_got(&mut f, &read_as(keys, &A));
        f.shared().set_readonly(false);
        focus(&mut f);
        drive(&mut f, &[a_up]);
        drive(&mut f, &X);
        assert_got(&mut f, &read_as(keys, &[A, X].concat()));
    }
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_windows_key_that_is_still_down_when_the_keyboard_is_back_goes_down_and_up_again(cx: &mut TestAppContext) {
    let [a_down, a_up] = A;
    let mut f = windows_pane(cx, "");
    focus(&mut f);
    drive(&mut f, &[a_down]);
    leave(&mut f);
    focus(&mut f);
    repeat(&mut f, 'a', false);
    drive(&mut f, &[a_up]);
    drive(&mut f, &X);
    assert_got(&mut f, &[A_DOWN, A_UP, A_DOWN, A_UP, X_DOWN, X_UP].concat());
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_key_goes_up_before_the_report_that_the_focus_left(cx: &mut TestAppContext) {
    let [x_down, x_up] = X;
    for (keys, down, up) in [
        (Keys::Records, X_DOWN, X_UP),
        (Keys::Kitty, "^[[120u", "^[[120;1:3u"),
        (Keys::Legacy, "x", ""),
    ] {
        let mut f = pane_with(cx, keys, "\\033[?1004h", "");
        focus(&mut f);
        drive(&mut f, &[x_down]);
        leave(&mut f);
        focus(&mut f);
        drive(&mut f, &[x_up, x_down, x_up]);
        assert_got(&mut f, &["^[[I", down, up, "^[[O^[[I", down, up].concat());
    }
}

/// Windows gives the release of a key no character while Alt is down.
#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_windows_key_with_alt_goes_up_with_no_character_when_the_view_loses_the_keyboard(cx: &mut TestAppContext) {
    let mut f = windows_pane(cx, "");
    focus(&mut f);
    let mut stroke = windows_letter('x', false, false);
    stroke.mods |= Mods::ALT;
    let view = f.view.clone();
    f.cx.update(|window, cx| view.update(cx, |view, cx| view.key_down(&stroke, window, cx)));
    leave(&mut f);
    assert_got(&mut f, "^[[88;45;120;1;2;1_^[[88;45;0;0;2;1_");
}

/// A key that gave a question back with its autorepeat is still down for the program.
#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_key_that_gave_a_question_back_goes_up_once_when_the_view_loses_the_keyboard(cx: &mut TestAppContext) {
    let [x_down, x_up] = X;
    for (keys, down, up) in [(Keys::Records, X_DOWN, X_UP), (Keys::Kitty, "^[[120u", "^[[120;1:3u")] {
        let mut f = pane_with(cx, keys, "", "");
        let handed_back = Rc::default();
        let hold = holder(&f.shared(), &handed_back);
        focus(&mut f);
        drive(&mut f, &[x_down]);
        hold();
        repeat(&mut f, 'x', false);
        assert_eq!(handed_back.get(), 1);
        leave(&mut f);
        focus(&mut f);
        repeat(&mut f, 'x', false);
        drive(&mut f, &[x_up, x_down, x_up]);
        assert_got(&mut f, &[down, up, down, up].concat());
    }
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_leader_held_as_the_view_loses_the_keyboard_goes_up_for_each_time_that_it_went_down(cx: &mut TestAppContext) {
    let [leader_down, leader_up] = LEADER;
    let (x, ctrl_a_up) = (X, ('a', true, false));
    for (keys, repeated) in [(Keys::Records, CTRL_A_DOWN), (Keys::Kitty, "^[[97;5:2u")] {
        let mut f = pane_with(cx, keys, "", "keybind = ctrl+a>c=copy_to_clipboard\n");
        let mut sent = String::new();
        // the program does not have the press yet, and the real release comes here or goes elsewhere
        for released in [&[leader_up][..], &[]] {
            focus(&mut f);
            drive(&mut f, &[leader_down]);
            leave(&mut f);
            focus(&mut f);
            drive(&mut f, released);
            assert_got(&mut f, &sent);
            drive(&mut f, &x);
            sent += &read_as(keys, &[leader_down, ctrl_a_up, x[0], x[1]]);
            assert_got(&mut f, &sent);
        }

        // the first autorepeat gives the program the leader, and the second waits
        drive(&mut f, &[leader_down]);
        repeat(&mut f, 'a', true);
        repeat(&mut f, 'a', true);
        leave(&mut f);
        sent += &[&read_as(keys, &[leader_down]), repeated, &read_as(keys, &[ctrl_a_up])].concat();
        assert_got(&mut f, &sent);
        focus(&mut f);
        drive(&mut f, &[leader_up]);
        drive(&mut f, &x);
        assert_got(&mut f, &[sent, read_as(keys, &x)].concat());
    }
}

/// The real release of the first press went elsewhere, so the next one is for the next press.
#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_leader_pressed_after_the_keyboard_is_back_has_its_own_release(cx: &mut TestAppContext) {
    let mut f = windows_pane(cx, "keybind = ctrl+a>c=copy_to_clipboard\n");
    let [a_down, _] = A;
    focus(&mut f);
    drive(&mut f, &[a_down]);
    leave(&mut f);
    focus(&mut f);
    drive(&mut f, &[LEADER, X].concat());
    assert_got(&mut f, &[A_DOWN, A_UP, CTRL_A_DOWN, A_UP, X_DOWN, X_UP].concat());
}

/// macOS sends no release of a key while Command is down.
#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_key_whose_release_never_came_goes_up_before_its_next_press(cx: &mut TestAppContext) {
    let [a_down, a_up] = A;
    for keys in [Keys::Records, Keys::Kitty, Keys::Legacy] {
        let mut f = pane_with(cx, keys, "", "keybind = ctrl+a>c=copy_to_clipboard\n");
        let read = |strokes: &[_], legacy: &str| match keys {
            Keys::Legacy => legacy.to_owned(),
            _ => read_as(keys, strokes),
        };
        drive(&mut f, &[&[a_down], LEADER.as_slice()].concat());
        assert_got(&mut f, &read(&A, "a"));
        drive(&mut f, &X);
        let mut sent = read(&[A, LEADER, X].concat(), "a^Ax");
        assert_got(&mut f, &sent);
        drive(&mut f, &[a_down, a_down, a_up]);
        sent += &read(&[A, A].concat(), "aa");
        assert_got(&mut f, &sent);
    }
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_leader_whose_release_never_came_goes_up_before_its_next_press(cx: &mut TestAppContext) {
    let ([leader_down, leader_up], ctrl_a_up) = (LEADER, ('a', true, false));
    for keys in [Keys::Records, Keys::Kitty] {
        let mut f = pane_with(cx, keys, "", "keybind = ctrl+a>c=copy_to_clipboard\n");
        drive(&mut f, &[leader_down]);
        assert_got(&mut f, "");
        // the second press breaks the sequence
        drive(&mut f, &[leader_down, leader_up]);
        drive(&mut f, &X);
        let sent = [&[leader_down, ctrl_a_up], LEADER.as_slice(), &X].concat();
        assert_got(&mut f, &read_as(keys, &sent));
    }
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_release_that_never_came_keeps_the_selection(cx: &mut TestAppContext) {
    let [c_down, c_up] = C;
    let select = |f: &Fixture<'_>| {
        f.pane()
            .select(GridPoint::viewport(0, 0), GridPoint::viewport(4, 0), false)
            .unwrap();
    };
    for keys in [Keys::Records, Keys::Kitty] {
        let mut f = pane_with(cx, keys, "", "keybind = ctrl+c=copy_to_clipboard\n");
        focus(&mut f);
        f.cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string("old".into()));
        drive(&mut f, &[c_down]);
        select(&f);
        drive(&mut f, &[('c', true, true)]);
        run_queued(&f.terminal, f.cx);
        let copied = f.cx.read_from_clipboard().and_then(|item| item.text());
        assert_eq!(copied.as_deref(), Some("ready"), "{keys:?}");
        assert_got(&mut f, &read_as(keys, &C));

        drive(&mut f, &[c_up, c_down]);
        select(&f);
        leave(&mut f);
        assert_got(&mut f, &read_as(keys, &[C, C].concat()));
        assert_eq!(f.selection().as_deref(), Some("ready"), "{keys:?}");
    }
}

/// Presses or releases the letter `key` of a Windows keyboard in the terminal that has the keyboard of `window`.
pub(crate) fn windows_key(key: char, down: bool, window: &mut Window, cx: &mut App) {
    let stroke = windows_letter(key, false, !down);
    if down {
        assert!(key_down(&stroke, window, cx));
        return;
    }
    let (view, _) = focused(window).expect("a terminal has the keyboard");
    view.update(cx, |view, _| view.release(&stroke)).unwrap();
}
