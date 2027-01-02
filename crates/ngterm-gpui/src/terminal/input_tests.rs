//! Headless tests of the terminal's input (plan > Task 14): key events as the terminal and the keymap read them, the
//! routing order (the window's keymap before ghostty's binds before the encoder), the input method's preedit, the
//! mouse's selections, reports and wheel, links, focus reports, and a program's clipboard access under the prompt.
//!
//! Panes run `/bin/sh` scripts with no `NGTERM_*` or `AGTERM_*` variable inherited; GPUI's test platform holds
//! the clipboards and records the URL it was asked to open, so nothing reaches the desktop. The fake face's cells are
//! 10x21 at scale 1 with 2 px of padding.

use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_kit::{
    AppContext as _, ClipboardItem, Context, CursorStyle, Entity, EntityInputHandler as _, InputEvent as _,
    InteractiveElement as _, IntoElement, Keystroke, Modifiers, MouseButton, MouseDownEvent, ParentElement as _,
    Pixels, Point, Render, ScrollDelta, ScrollEvent, Styled as _, TestAppContext, VisualTestContext, Window, div,
    point, px, size,
};
use ngterm_core::clipboard_policy::{ClipboardAccess, ClipboardDecision};
use ngterm_core::ghostty_config::binds::KeyAction;
use ngterm_core::ghostty_config::{DEFAULTS, Loader};
use ngterm_core::keymap::{CustomCommand, linux_defaults, parse_keymap};
use ngterm_core::link_policy::{ClickIntent, ClickOrigin};
use ngterm_core::persist::settings::LinkOpenMode;
use ngterm_host::Surface as _;
use ngterm_term::{GridPoint, Pane, PaneCommand, PaneConfig, SelectionText};

use super::input::{self, KeyStroke, NativeKey, Source};
use super::links::{self, LinkKind};
use super::tests::run_queued;
use super::{KeyHold, Terminal, TerminalConfig, TerminalEvent, TerminalSpec, TerminalView, ViewRole};
use crate::keymap_dispatch::{self, Fired, KeyOrigin};

const DEADLINE: Duration = Duration::from_secs(20);

// ---------------------------------------------------------------------------------------------------------------
// key events

fn keystroke(text: &str) -> Keystroke {
    crate::parse_keystroke(text).with_simulated_ime()
}

#[test]
fn a_native_key_is_its_physical_key_with_the_layouts_character() {
    // the Russian layout's С key is the US C key: ctrl+shift+key_c still copies
    let native = NativeKey {
        keycode: 54,
        modifiers: Modifiers {
            control: true,
            shift: true,
            ..Modifiers::default()
        },
        unshifted: Some('с'),
        ascii_layout: false,
        text: "С".into(),
        ..NativeKey::default()
    };
    let stroke = KeyStroke::new(&keystroke("ctrl-shift-c"), &Source::Native(native), false);
    assert_eq!(stroke.key.name(), "key_c");
    assert_eq!(stroke.unshifted, Some('с'));
    assert_eq!(input::chord(&stroke).map(|chord| chord.key).as_deref(), Some("c"));
    for (code, name) in [
        (36, "enter"),
        (111, "arrow_up"),
        (10, "digit_1"),
        (9, "escape"),
        (9999, "unidentified"),
    ] {
        assert_eq!(input::physical_key(code).name(), name, "{code}");
    }
}

#[test]
fn a_windows_key_carries_its_record_to_the_terminal() {
    // AltGr+Q on a German keyboard, then the Up arrow
    let altgr_q = input::win32_key(0x51, 0x10, "@");
    let native = NativeKey {
        keycode: 24,
        modifiers: Modifiers {
            control: true,
            alt: true,
            ..Modifiers::default()
        },
        text: "@".into(),
        sides: ngterm_term::ModSides::ALT,
        win32: altgr_q,
        ..NativeKey::default()
    };
    let stroke = |release| KeyStroke::new(&keystroke("q"), &Source::Native(native.clone()), release);
    let press = stroke(false);
    assert_eq!(press.input().win32, altgr_q);
    assert_eq!(press.input().sides, ngterm_term::ModSides::ALT);
    let release = stroke(true).input().win32.map(|key| (key.virtual_key, key.character));
    assert_eq!(release, Some((0x51, Some(0))), "a release under Alt types nothing");
    let up = input::win32_key(0x26, 0xe048, "").map(|key| (key.scan_code, key.extended));
    assert_eq!(up, Some((0x48, true)));
    assert_eq!(input::win32_key(0xe5, 0x1e, ""), None, "the input method's key");
}

#[test]
fn a_pending_dead_key_does_not_give_its_accent_to_the_record_of_enter() {
    let character = |typed| input::win32_key(0x0d, 0x1c, typed).and_then(|key| key.character);
    assert_eq!(character("~\r"), Some(13));
    assert_eq!(character("\r"), Some(13));
    assert_eq!(character(""), Some(0));
}

#[test]
fn a_windows_scan_code_is_the_same_physical_key_as_its_xkb_keycode() {
    // Windows reports set-1 scan codes, `0xE0`-prefixed for the extended keys
    for (scan_code, name) in [
        (0x2e, "key_c"),
        (0x1c, "enter"),
        (0xe01c, "numpad_enter"),
        (0xe048, "arrow_up"),
        (0x48, "numpad_8"),
        (0x02, "digit_1"),
        (0x01, "escape"),
        (0x56, "intl_backslash"),
    ] {
        let keycode = input::xkb_keycode_of_scan_code(scan_code).unwrap_or(0);
        assert_eq!(input::physical_key(keycode).name(), name, "{scan_code:#x}");
    }
    assert_eq!(input::xkb_keycode_of_scan_code(0xffff), None);
}

#[test]
fn an_extended_key_s_scan_code_takes_its_prefix() {
    // the Up arrow, which a layout may give as the keypad's 8
    assert_eq!(input::extended_scan_code(0x48, 0x26, 0), 0xe048);
    assert_eq!(input::extended_scan_code(0xe048, 0x26, 0), 0xe048);
    // Enter, and the keypad's Enter by the event's extended flag
    assert_eq!(input::extended_scan_code(0x1c, 0x0d, 0), 0x1c);
    assert_eq!(input::extended_scan_code(0x1c, 0x0d, 0xe000), 0xe01c);
    assert_eq!(input::extended_scan_code(0, 0x26, 0xe000), 0);
}

#[cfg(windows)]
#[test]
fn a_key_synthesized_without_a_scan_code_takes_its_virtual_keys() {
    // the keys that type no text, on every layout: Enter, the Up arrow (extended)
    assert_eq!(input::virtual_key_scan_code(0x0d, 0), 0x1c);
    assert_eq!(input::virtual_key_scan_code(0x26, 0), 0xe048);
    for (virtual_key, name) in [(0x0d, "enter"), (0x26, "arrow_up")] {
        let keycode = input::xkb_keycode_of_scan_code(input::virtual_key_scan_code(virtual_key, 0)).unwrap_or(0);
        assert_eq!(input::physical_key(keycode).name(), name);
    }
}

#[test]
fn a_key_press_is_classified_for_the_status_glyph_as_the_gtk_build_does() {
    use ngterm_core::model::StatusKeystroke::{Interrupt, Other, Submit};
    let classify = |text: &str| input::status_keystroke(&KeyStroke::new(&keystroke(text), &Source::Keystroke, false));
    for (text, expected) in [
        ("escape", Interrupt),
        ("shift-escape", Interrupt),
        ("ctrl-c", Interrupt),
        ("ctrl-shift-c", Other),
        ("enter", Submit),
        ("shift-enter", Other),
        ("alt-enter", Other),
        ("a", Other),
    ] {
        assert_eq!(classify(text), expected, "{text}");
    }
    // the Russian layout's С key with Ctrl is a bare Ctrl-C; Dvorak's `j` on the physical C key is not
    let native = |text: &str, unshifted: char| NativeKey {
        keycode: 54,
        modifiers: Modifiers {
            control: true,
            ..Modifiers::default()
        },
        unshifted: Some(unshifted),
        text: text.into(),
        ..NativeKey::default()
    };
    let at_c =
        |key: NativeKey| input::status_keystroke(&KeyStroke::new(&keystroke("ctrl-c"), &Source::Native(key), false));
    assert_eq!(at_c(native("с", 'с')), Interrupt);
    assert_eq!(at_c(native("j", 'j')), Other);
}

/// A press of the key at XKB `keycode` that types `text`, `composing` when it is a dead key.
fn dead_key_press(name: &str, keycode: u32, text: &str, composing: bool) -> KeyStroke {
    let gpui = keystroke(name);
    let native = NativeKey {
        keycode,
        modifiers: gpui.modifiers,
        text: text.into(),
        composing,
        ..NativeKey::default()
    };
    KeyStroke::new(&gpui, &Source::Native(native), false)
}

/// The U.S. layout's Option-e (acute, state 1) and Option-u (umlaut, state 2) dead keys, as `UCKeyTranslate` composes
/// them; `Option` is recorded so a test can see what the composition asked for.
fn us_dead_keys(seen: &std::cell::Cell<Option<bool>>) -> impl Fn(u32, bool, bool, bool, u32) -> (String, u32) + '_ {
    move |keycode, _shift, option, _caps, state| {
        seen.set(Some(option));
        let accent = ["", "´", "¨"][state as usize];
        match (keycode, option, state) {
            (26, true, _) => (accent.to_owned(), 1),
            (30, true, _) => (accent.to_owned(), 2),
            (26, false, 1) => ("é".to_owned(), 0),
            (30, false, 2) => ("ü".to_owned(), 0),
            (38, false, 2) => ("ä".to_owned(), 0),
            (65, false, _) => (if state == 0 { " " } else { accent }.to_owned(), 0),
            (10, false, _) => (format!("{accent}1"), 0),
            (38, false, _) => (format!("{accent}a"), 0),
            _ => (format!("{accent}?"), 0),
        }
    }
}

#[test]
fn a_dead_key_composes_with_the_next_key_and_leaves_nothing_pending() {
    use input::{Compose, DeadKeys};
    let seen = std::cell::Cell::new(None);
    let mut dead = DeadKeys::default();
    let mut press = |stroke: &KeyStroke| dead.step(stroke, us_dead_keys(&seen));
    let pending = |accent: &str, committed: &str| Compose::Pending {
        accent: accent.into(),
        committed: committed.into(),
    };
    let alt_e = dead_key_press("alt-e", 26, "´", true);
    let alt_u = dead_key_press("alt-u", 30, "¨", true);
    for (strokes, expected) in [
        (
            vec![&alt_e, &dead_key_press("e", 26, "e", false)],
            vec![pending("´", ""), Compose::Composed("é".into())],
        ),
        (
            vec![&alt_u, &dead_key_press("u", 30, "u", false)],
            vec![pending("¨", ""), Compose::Composed("ü".into())],
        ),
        (
            vec![&alt_u, &dead_key_press("a", 38, "a", false)],
            vec![pending("¨", ""), Compose::Composed("ä".into())],
        ),
        (
            vec![&alt_e, &dead_key_press("space", 65, " ", false)],
            vec![pending("´", ""), Compose::Composed("´".into())],
        ),
        (
            vec![&alt_e, &dead_key_press("1", 10, "1", false)],
            vec![pending("´", ""), Compose::Composed("´1".into())],
        ),
        // a dead key the layout cannot join commits the first accent and waits with its own
        (
            vec![&alt_e, &alt_u, &dead_key_press("u", 30, "u", false)],
            vec![pending("´", ""), pending("¨", "´"), Compose::Composed("ü".into())],
        ),
    ] {
        let got: Vec<Compose> = strokes.into_iter().map(&mut press).collect();
        assert_eq!(got, expected);
        assert_eq!(
            press(&dead_key_press("1", 10, "1", false)),
            Compose::Pass,
            "nothing stays pending after {got:?}"
        );
    }
}

#[test]
fn a_key_with_no_text_or_with_control_drops_a_pending_accent() {
    use input::{Compose, DeadKeys};
    let seen = std::cell::Cell::new(None);
    let alt_e = dead_key_press("alt-e", 26, "´", true);
    for next in [
        dead_key_press("enter", 36, "\r", false),
        dead_key_press("left", 113, "", false),
        dead_key_press("ctrl-c", 54, "c", false),
        dead_key_press("cmd-v", 55, "v", false),
    ] {
        let mut dead = DeadKeys::default();
        dead.step(&alt_e, us_dead_keys(&seen));
        seen.set(None);
        assert_eq!(dead.step(&next, us_dead_keys(&seen)), Compose::Dropped, "{next:?}");
        assert_eq!(seen.get(), None, "{next:?} never reached the layout");
        assert!(!dead.is_pending());
    }
}

#[test]
fn backspace_or_escape_cancels_a_pending_accent_and_goes_no_further() {
    use input::{Compose, DeadKeys};
    let seen = std::cell::Cell::new(None);
    let alt_e = dead_key_press("alt-e", 26, "´", true);
    for next in [
        dead_key_press("backspace", 22, "\u{7f}", false),
        dead_key_press("escape", 9, "\u{1b}", false),
    ] {
        let mut dead = DeadKeys::default();
        dead.step(&alt_e, us_dead_keys(&seen));
        seen.set(None);
        assert_eq!(dead.step(&next, us_dead_keys(&seen)), Compose::Cancelled, "{next:?}");
        assert_eq!(seen.get(), None, "{next:?} never reached the layout");
        assert!(!dead.is_pending());
        assert_eq!(
            dead.step(&next, us_dead_keys(&seen)),
            Compose::Pass,
            "{next:?} with nothing pending"
        );
    }
    let mut dead = DeadKeys::default();
    dead.step(&alt_e, us_dead_keys(&seen));
    let ctrl_backspace = dead_key_press("ctrl-backspace", 22, "\u{7f}", false);
    assert_eq!(dead.step(&ctrl_backspace, us_dead_keys(&seen)), Compose::Dropped);
}

#[test]
fn a_posted_string_drops_a_pending_accent_and_never_starts_one() {
    use input::{Compose, DeadKeys};
    let seen = std::cell::Cell::new(None);
    let posted = |text: &str| KeyStroke {
        posted_text: true,
        ..dead_key_press("a", 38, text, false)
    };
    let mut dead = DeadKeys::default();
    dead.step(&dead_key_press("alt-e", 26, "´", true), us_dead_keys(&seen));
    seen.set(None);
    assert_eq!(dead.step(&posted("ж"), us_dead_keys(&seen)), Compose::Dropped);
    assert_eq!(seen.get(), None, "the posted string never reached the layout");
    assert!(!dead.is_pending());
    assert_eq!(dead.step(&posted("é"), us_dead_keys(&seen)), Compose::Pass);
    assert!(!dead.is_pending());
}

#[test]
fn a_release_or_a_plain_key_passes_and_option_as_alt_composes_without_option() {
    use input::{Compose, DeadKeys};
    let seen = std::cell::Cell::new(None);
    let mut dead = DeadKeys::default();
    assert_eq!(
        dead.step(&dead_key_press("a", 38, "a", false), us_dead_keys(&seen)),
        Compose::Pass
    );
    assert_eq!(
        seen.get(),
        None,
        "a plain key with nothing pending never reaches the layout"
    );
    dead.step(&dead_key_press("alt-e", 26, "´", true), us_dead_keys(&seen));
    let mut release = dead_key_press("alt-e", 26, "´", true);
    release.action = ngterm_core::ghostty_config::binds::KeyAction::Release;
    assert_eq!(dead.step(&release, us_dead_keys(&seen)), Compose::Pass);
    assert!(dead.is_pending(), "a release leaves the composition");
    let mut as_alt = dead_key_press("alt-a", 38, "a", false);
    as_alt.option_as_alt = true;
    assert_eq!(dead.step(&as_alt, us_dead_keys(&seen)), Compose::Composed("´a".into()));
    assert_eq!(seen.get(), Some(false), "Option as Alt is not the layout's Option");
    dead.step(&dead_key_press("alt-e", 26, "´", true), us_dead_keys(&seen));
    dead.clear();
    assert_eq!(
        dead.step(&dead_key_press("e", 26, "e", false), us_dead_keys(&seen)),
        Compose::Pass
    );
}

#[test]
fn without_a_native_key_the_key_is_read_off_a_us_keyboard() {
    let bang = KeyStroke::new(&keystroke("!"), &Source::Keystroke, false);
    assert_eq!(
        (bang.key.name(), bang.unshifted, bang.text.as_str()),
        ("digit_1", Some('1'), "!")
    );
    assert!(
        bang.mods.contains(ngterm_core::ghostty_config::binds::Mods::SHIFT),
        "Shift restored"
    );
    let ctrl_a = KeyStroke::new(&keystroke("ctrl-a"), &Source::Keystroke, false);
    assert_eq!((ctrl_a.key.name(), ctrl_a.unshifted), ("key_a", Some('a')));
    for (text, name) in [
        ("enter", "enter"),
        ("f5", "f5"),
        ("pageup", "page_up"),
        ("space", "space"),
    ] {
        assert_eq!(
            KeyStroke::new(&keystroke(text), &Source::Keystroke, false).key.name(),
            name
        );
    }
    let release = KeyStroke::new(&keystroke("a"), &Source::Keystroke, true);
    assert_eq!(release.action, ngterm_core::ghostty_config::binds::KeyAction::Release);
    // input method text has no position
    let text = KeyStroke::new(&keystroke("é"), &Source::Text, false);
    assert_eq!((text.key.name(), text.text.as_str()), ("unidentified", "é"));
}

#[test]
fn chords_name_keys_as_the_keymap_does() {
    let chord = |text: &str| input::chord(&KeyStroke::new(&keystroke(text), &Source::Keystroke, false));
    let t = chord("ctrl-shift-t").unwrap();
    assert_eq!(t.key, "t");
    assert_eq!(
        t.mods,
        ngterm_core::keymap::Modifiers::CONTROL | ngterm_core::keymap::Modifiers::SHIFT
    );
    assert_eq!(chord("backspace").unwrap().key, "delete");
    assert_eq!(chord("enter").unwrap().key, "return");
    assert_eq!(
        chord("super-left").unwrap().mods,
        ngterm_core::keymap::Modifiers::COMMAND
    );
    // upstream's chordKey: by what the layout types, or the Latin key on a layout that types no ASCII
    assert_eq!(input::chord_key(32, Some('щ'), false).as_deref(), Some("o"));
    assert_eq!(input::chord_key(54, Some('j'), true).as_deref(), Some("j"));
    assert_eq!(input::chord_key(94, Some('/'), false), None);
    assert_eq!(input::chord_key(65, Some(' '), true), None);
    assert_eq!(input::latin_key(51), Some("\\"));
}

/// Upstream's #796, fed as the macOS record will feed it (module docs): a chord holding Command resolves its base key
/// from what the key types with only Command applied, any other chord from what it types plain.
#[test]
fn a_cmd_chord_resolves_through_the_command_table() {
    use ngterm_core::keymap::Modifiers as Keymap;
    let chord = |text: &str, keycode: u32, plain: char, command: char| {
        let held = keystroke(text).modifiers;
        let native = NativeKey {
            keycode,
            modifiers: held,
            unshifted: Some(plain),
            ascii_layout: true,
            command: held.platform.then_some(command),
            ..NativeKey::default()
        };
        input::chord(&KeyStroke::new(&keystroke(text), &Source::Native(native), false)).unwrap()
    };
    // Dvorak - QWERTY ⌘: the QWERTY D key (XKB 40) types `e`, and `d` under Command
    let cmd_d = chord("super-e", 40, 'e', 'd');
    assert_eq!((cmd_d.mods, cmd_d.key.as_str()), (Keymap::COMMAND, "d"));
    let ctrl_e = chord("ctrl-e", 40, 'e', 'd');
    assert_eq!(
        (ctrl_e.mods, ctrl_e.key.as_str()),
        (Keymap::CONTROL, "e"),
        "no Command, no Command table"
    );
    // Lithuanian: the number row's first key (XKB 10) types `ą`, and `1` under Command, so `cmd+ą` no longer matches
    let cmd_1 = chord("super-ą", 10, 'ą', '1');
    assert_eq!((cmd_1.mods, cmd_1.key.as_str()), (Keymap::COMMAND, "1"));
    // Shift held beside Command stays out of the lookup: the base is the Command table's unshifted character
    let shift_cmd = chord("shift-super-e", 40, 'e', 'd');
    assert_eq!(
        (shift_cmd.mods, shift_cmd.key.as_str()),
        (Keymap::COMMAND | Keymap::SHIFT, "d")
    );
    // a record without a Command character (Linux, Windows) keeps the plain one
    let native = NativeKey {
        keycode: 40,
        modifiers: keystroke("super-e").modifiers,
        unshifted: Some('e'),
        ascii_layout: true,
        ..NativeKey::default()
    };
    let linux = input::chord(&KeyStroke::new(&keystroke("super-e"), &Source::Native(native), false)).unwrap();
    assert_eq!(linux.key, "e");
}

#[test]
fn the_wheel_multiplier_and_the_pointer_shapes_follow_ghostty() {
    use ngterm_term::MouseShape;
    assert_eq!(super::scroll_multiplier(None), (1.0, 3.0));
    assert_eq!(super::scroll_multiplier(Some("precision:2,discrete:5")), (2.0, 5.0));
    assert_eq!(super::scroll_multiplier(Some("4")), (4.0, 4.0));
    assert_eq!(super::scroll_multiplier(Some("discrete:0")), (1.0, 0.01));
    assert_eq!(super::cursor_style(MouseShape::Default), CursorStyle::IBeam);
    assert_eq!(super::cursor_style(MouseShape::Pointer), CursorStyle::PointingHand);
    assert_eq!(super::cursor_style(MouseShape::EwResize), CursorStyle::ResizeLeftRight);
}

// ---------------------------------------------------------------------------------------------------------------
// links on a real pane

/// `sh -c script` with the inherited `NGTERM_*`/`AGTERM_*` variables removed, in `dir`.
fn command(script: &str, dir: &Path) -> PaneCommand {
    let mut command = PaneCommand::new("/bin/sh").arg("-c").arg(script).cwd(dir);
    for (key, _) in std::env::vars_os() {
        let name = key.to_string_lossy();
        if name.starts_with("NGTERM_") || name.starts_with("AGTERM_") {
            command = command.env_remove(key);
        }
    }
    command
}

fn wait_frame(pane: &Pane, needle: &str) -> std::sync::Arc<ngterm_term::Frame> {
    let deadline = Instant::now() + DEADLINE;
    loop {
        let frame = pane.frame().frame;
        if frame.lines().join("\n").contains(needle) {
            return frame;
        }
        assert!(Instant::now() < deadline, "timed out:\n{}", frame.lines().join("\n"));
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn urls_are_found_across_soft_wraps_and_osc8_links_by_their_cells() {
    let dir = tempfile::tempdir().unwrap();
    let size = ngterm_term::GridSize {
        cols: 20,
        rows: 4,
        cell_width: 10,
        cell_height: 20,
    };
    let script = "printf 'go https://example.com/a/long/path. \\033]8;;https://osc8.test/x\\033\\\\[here]\\033]8;;\\033\\\\'; \
                  exec sleep 30";
    let pane = Pane::spawn(&command(script, dir.path()), &PaneConfig::new(size)).unwrap();
    let frame = wait_frame(&pane, "e]");
    // `go https://example.c` / `om/a/long/path. [her` / `e]`
    let url = links::url_at(&frame, 5, 1).expect("a URL on the wrapped row");
    assert_eq!(url.url, "https://example.com/a/long/path");
    assert_eq!(url.kind, LinkKind::Url);
    assert_eq!(url.cells, [(0, 3, 19), (1, 0, 13)]);
    assert!(url.covers(4, 0) && !url.covers(14, 1), "the full stop is no part of it");
    assert_eq!(links::url_at(&frame, 0, 0), None, "`go` is no link");
    let osc8 = links::osc8_at(&pane, &frame, 16, 1).expect("the hyperlinked cells");
    assert_eq!(osc8.url, "https://osc8.test/x");
    assert_eq!(osc8.cells, [(1, 16, 19)]);
    // Ctrl (or Super) alone makes them live; the hyperlink wins over a URL under it
    let mods = ngterm_core::ghostty_config::binds::Mods::CTRL;
    assert_eq!(
        links::link_at(&pane, &frame, GridPoint::viewport(16, 1), mods, true).map(|link| link.kind),
        Some(LinkKind::Osc8)
    );
    let none = ngterm_core::ghostty_config::binds::Mods::empty();
    assert_eq!(
        links::link_at(&pane, &frame, GridPoint::viewport(16, 1), none, true),
        None
    );
}

// ---------------------------------------------------------------------------------------------------------------
// the terminal in a test window

fn config(extra: &str) -> TerminalConfig {
    let mut loader = Loader::new(None);
    loader.load_text("ghostty-defaults.conf", DEFAULTS);
    loader.load_text(
        "test.conf",
        &format!("font-size = 12\ncopy-on-select = primary\nwindow-padding-x = 2\nwindow-padding-y = 2\n{extra}"),
    );
    TerminalConfig::from_ghostty(&loader.finish().finalize(false, &[]).config)
}

type Events = Rc<std::cell::RefCell<Vec<TerminalEvent>>>;

struct Fixture<'a> {
    terminal: Entity<Terminal>,
    view: Entity<TerminalView>,
    events: Events,
    cx: &'a mut VisualTestContext,
    dir: tempfile::TempDir,
    _end: super::QuitAtEnd,
}

impl Fixture<'_> {
    fn pane(&self) -> Rc<Pane> {
        self.terminal
            .read_with(self.cx, |terminal, _| terminal.shared().pane().unwrap())
    }

    /// Runs the app until `done` holds (the pane's threads run meanwhile), or fails.
    fn settle(&mut self, mut done: impl FnMut(&mut Self) -> bool) {
        let deadline = Instant::now() + DEADLINE;
        loop {
            super::run_frame(self.cx);
            if done(self) {
                return;
            }
            assert!(Instant::now() < deadline, "timed out:\n{}", self.painted());
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn painted(&mut self) -> String {
        self.view.read_with(self.cx, |view, _| {
            view.painted().map(|frame| frame.lines().join("\n")).unwrap_or_default()
        })
    }

    fn wait_painted(&mut self, needle: &str) {
        self.settle(|fixture| fixture.painted().contains(needle));
    }

    /// Sends the script a line and waits until the terminal shows `needle`, with no frame for the view to draw it.
    fn next_line_unpainted(&mut self, needle: &str) {
        self.pane().write(b"\r").unwrap();
        let deadline = Instant::now() + DEADLINE;
        while !self.pane().frame().frame.lines().join("\n").contains(needle) {
            assert!(Instant::now() < deadline, "timed out waiting for {needle}");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(!self.painted().contains(needle), "the view drew {needle} already");
    }

    /// Whether the window shows an alert (the clipboard prompt).
    fn alert_open(&mut self) -> bool {
        self.cx
            .update(|window, cx| crate::modal::alert_open(window.window_handle(), cx))
    }

    /// Answers the front alert with `label`, its check set to `remember` first.
    fn answer_alert(&mut self, label: &str, remember: bool) {
        let label = label.to_owned();
        self.cx.update(|window, cx| {
            let alert = crate::modal::front_alert(window.window_handle(), cx).expect("an alert");
            alert.update(cx, |alert, cx| alert.set_checked(remember, cx));
            assert!(crate::modal::answer_front_alert(window, &label, cx));
        });
    }

    fn focus(&mut self) {
        let view = self.view.clone();
        self.cx.update(|window, cx| {
            let focus = view.read(cx).focus.clone();
            window.focus(&focus, cx);
        });
        self.cx.run_until_parked();
    }

    /// The window position of the middle of viewport cell (`col`, `row`).
    fn at(col: u16, row: u16) -> Point<Pixels> {
        point(
            px(2.0 + f32::from(col) * 10.0 + 5.0),
            px(2.0 + f32::from(row) * 21.0 + 10.0),
        )
    }

    fn click(&mut self, col: u16, row: u16, modifiers: Modifiers) {
        let at = Self::at(col, row);
        self.cx.simulate_mouse_down(at, MouseButton::Left, modifiers);
        self.cx.simulate_mouse_up(at, MouseButton::Left, modifiers);
    }

    fn selection(&self) -> Option<String> {
        self.pane().selection_text(SelectionText::Raw)
    }

    /// Presses and releases each key of `keys` (space-separated, GPUI's keystroke syntax).
    fn type_keys(&mut self, keys: &str) {
        for key in keys.split(' ') {
            let keystroke = keystroke(key);
            let pressed = keystroke.clone();
            self.cx.update(|window, cx| window.dispatch_keystroke(pressed, cx));
            self.cx.simulate_event(gpui_kit::KeyUpEvent { keystroke });
        }
        self.cx.run_until_parked();
    }

    /// What the program of [`prompt_script`] got. A last key ends it.
    fn program_input(&mut self) -> String {
        self.type_keys("x");
        let file = self.dir.path().join("input");
        let read = || std::fs::read_to_string(&file).unwrap_or_default();
        self.settle(|_| read().ends_with('x'));
        read()
    }

    /// What the program wrote to the file `mouse-input`, escaped. A last key ends it.
    fn mouse_input(&mut self) -> String {
        self.focus();
        self.type_keys("x");
        let file = self.dir.path().join("mouse-input");
        let read = || std::fs::read(&file).unwrap_or_default();
        self.settle(|_| read().ends_with(b"x"));
        read().strip_suffix(b"x").unwrap_or_default().escape_ascii().to_string()
    }

    /// Lets the program of [`drag_script`] write its change, and waits until the terminal has it.
    fn change(&mut self) {
        std::fs::write(self.dir.path().join("go"), "").unwrap();
        self.settle(|f| f.pane().frame().frame.lines().join("\n").contains("changed"));
    }

    /// Makes the test window the active one, as a window holding the keyboard is.
    fn activate(&mut self) {
        self.cx.update(|window, _| window.activate_window());
        self.cx.run_until_parked();
    }
}

/// A terminal with `config` running `script` (which prints `ready`) in a 640x480 test window, its events collected.
fn fixture<'a>(cx: &'a mut TestAppContext, script: &str, config: TerminalConfig) -> Fixture<'a> {
    fixture_host(cx, script, config, None)
}

fn fixture_host<'a>(
    cx: &'a mut TestAppContext,
    script: &str,
    config: TerminalConfig,
    remote_host: Option<String>,
) -> Fixture<'a> {
    let dir = tempfile::tempdir().unwrap();
    // the pane's threads wake the pump from outside the test scheduler
    cx.executor().allow_parking();
    let command = command(script, dir.path());
    let spawn: super::Spawn = Box::new(move |config: PaneConfig| Pane::spawn(&command, &config));
    let spec = TerminalSpec {
        remote_host,
        token: "pane-token".into(),
        live: false,
        font_size: None,
    };
    let terminal = cx.new(|cx| Terminal::new(spec, config, spawn, cx));
    let mut fixture = mounted(cx, terminal, dir);
    fixture.wait_painted("ready");
    fixture
}

/// `terminal` in a 640x480 test window, its events collected.
fn mounted(cx: &mut TestAppContext, terminal: Entity<Terminal>, dir: tempfile::TempDir) -> Fixture<'_> {
    let end = super::QuitAtEnd(cx.clone());
    let events: Events = Rc::default();
    let seen = Rc::clone(&events);
    cx.update(|cx| {
        cx.subscribe(&terminal, move |_, event: &TerminalEvent, _| {
            seen.borrow_mut().push(event.clone());
        })
        .detach();
    });
    let (view, cx) = cx.add_window_view(|_, cx| TerminalView::new(&terminal, ViewRole::Owner, cx));
    cx.simulate_scale_factor_change(1.0);
    cx.simulate_resize(size(px(640.), px(480.)));
    Fixture {
        terminal,
        view,
        events,
        cx,
        dir,
        _end: end,
    }
}

/// Keeps what it reads in the file `read`.
const RECORD: &str = "stty -echo -icanon; printf 'ready\\r\\n'; exec cat > read";

/// A terminal with the keyboard whose launch did not come yet, and that launch, which runs `script`.
fn not_ready<'a>(cx: &'a mut TestAppContext, script: &str) -> (Fixture<'a>, super::Spawn) {
    not_ready_with(cx, script, config(""))
}

fn not_ready_with<'a>(cx: &'a mut TestAppContext, script: &str, config: TerminalConfig) -> (Fixture<'a>, super::Spawn) {
    let dir = tempfile::tempdir().unwrap();
    cx.executor().allow_parking();
    let command = command(script, dir.path());
    let spawn: super::Spawn = Box::new(move |config: PaneConfig| Pane::spawn(&command, &config));
    let terminal = cx.new(|cx| Terminal::gated(TerminalSpec::default(), config, Box::new(|| {}), cx));
    let mut f = mounted(cx, terminal, dir);
    f.activate();
    f.focus();
    super::run_frame(f.cx);
    (f, spawn)
}

impl Fixture<'_> {
    fn launch(&mut self, spawn: super::Spawn) {
        let shared = self
            .terminal
            .read_with(self.cx, |terminal, _| Rc::clone(terminal.shared()));
        assert!(shared.is_waiting(), "the terminal waits for its launch");
        shared.launch_with(spawn, false);
    }

    /// What the program of [`RECORD`] read, once it has the last key `end`. Not what the terminal shows: the kernel
    /// echoes what comes before the script turns the echo off.
    fn got(&mut self, end: &str) -> String {
        self.type_keys(end);
        let file = self.dir.path().join("read");
        let read = || std::fs::read_to_string(&file).unwrap_or_default();
        self.settle(|_| read().ends_with(end));
        read()
    }
}

/// `cat -v` behind a tty that echoes nothing itself: what reaches the program is printed visibly.
const ECHO: &str = "stty -echo -icanon; printf 'ready\\r\\n'; exec cat -v";

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn remote_ctrl_v_reads_the_viewers_clipboard_and_respects_bindings(cx: &mut TestAppContext) {
    let script = "stty raw -echo; printf 'ready\\r\\n'; exec cat -v";
    let mut f = fixture_host(cx, script, config(""), Some("remote".to_owned()));
    f.cx.write_to_clipboard(ClipboardItem::new_string("remote-paste".into()));
    f.focus();
    f.type_keys("ctrl-v");
    f.wait_painted("remote-paste");
    assert!(!f.painted().contains("^V"));
    f.cx.write_to_clipboard(ClipboardItem::new_string("shift-paste".into()));
    f.type_keys("ctrl-shift-v");
    f.wait_painted("shift-paste");
    f.terminal.update(f.cx, |terminal, cx| {
        terminal.set_config(config("keybind = ctrl+v=text:custom-bind\n"), cx);
    });
    f.cx.write_to_clipboard(ClipboardItem::new_string("must-not-paste".into()));
    f.type_keys("ctrl-v");
    f.wait_painted("custom-bind");
    assert!(!f.painted().contains("must-not-paste"));
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn local_ctrl_v_still_reaches_the_program(cx: &mut TestAppContext) {
    let script = "stty raw -echo; printf 'ready\\r\\n'; exec cat -v";
    let mut f = fixture(cx, script, config(""));
    f.cx.write_to_clipboard(ClipboardItem::new_string("must-not-paste".into()));
    f.focus();
    f.type_keys("ctrl-v");
    f.wait_painted("^V");
    assert!(!f.painted().contains("must-not-paste"));
}

/// The system can hand over the next key before the loop has a turn.
#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_paste_goes_in_before_the_next_key(cx: &mut TestAppContext) {
    let mut f = fixture(cx, RECORD, config("keybind = ctrl+b=paste_from_selection"));
    f.cx.write_to_clipboard(ClipboardItem::new_string("PASTE".into()));
    f.cx.update(|_, cx| {
        let selected = ClipboardItem::new_string("SELECTED".into());
        super::selection_clipboard::write(ngterm_term::ClipboardLocation::Selection, selected, cx);
    });
    f.focus();
    f.cx.update(|window, cx| {
        for key in ["a", "ctrl-shift-v", "b", "ctrl-b", "c"] {
            window.dispatch_keystroke(keystroke(key), cx);
        }
    });
    assert_eq!(f.got("z"), "aPASTEbSELECTEDcz");
}

/// The paste chords on a pane another machine leads refuse the paste with the covered text and keep the lead there,
/// as upstream's Edit ▸ Paste does; any other key still takes the pane over.
#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_paste_chord_on_a_covered_pane_refuses_and_keeps_the_lead(cx: &mut TestAppContext) {
    let script = "stty raw -echo; printf 'ready\\r\\n'; exec cat -v";
    let mut f = fixture_host(cx, script, config(""), Some("remote".to_owned()));
    f.cx.write_to_clipboard(ClipboardItem::new_string("never-pasted".into()));
    f.focus();
    let shared = f.view.read_with(f.cx, |view, _| Rc::clone(view.shared()));
    let takeovers = Rc::new(std::cell::Cell::new(0));
    let counted = Rc::clone(&takeovers);
    shared.set_lead_covered(true);
    shared.hold_keys(Some(KeyHold::every_key(move || counted.set(counted.get() + 1))));
    for chord in ["ctrl-shift-v", "ctrl-v"] {
        f.events.borrow_mut().clear();
        f.type_keys(chord);
        run_queued(&f.terminal, f.cx);
        let refused = f.events.borrow().iter().any(|event| {
            matches!(event, TerminalEvent::Paste { notice: ngterm_core::paste_transfer::PasteNotice::Failed(reason), .. }
                if reason == super::paste::COVERED)
        });
        assert!(refused, "{chord}: {:?}", f.events.borrow());
        assert_eq!(takeovers.get(), 0, "{chord} took the lead");
    }
    f.type_keys("a");
    assert_eq!(takeovers.get(), 1, "another key takes the pane over");
    assert!(!f.painted().contains("never-pasted"));
}

/// Holds a question on the terminal of `shared` at each call, as the core and the window's sync do; `handed_back` counts
/// those that went back.
pub(super) fn holder(shared: &Rc<super::Shared>, handed_back: &Rc<std::cell::Cell<u32>>) -> impl Fn() + use<> {
    let book = Rc::new(std::cell::Cell::new(false));
    let (held, counted) = (Rc::clone(&book), Rc::clone(handed_back));
    shared.on_hand_back(Rc::new(move |_| {
        counted.set(counted.get() + u32::from(held.get()));
        held.replace(false)
    }));
    let shared = Rc::clone(shared);
    move || {
        book.set(true);
        shared.set_question_held(true);
    }
}

/// Upstream's `testTheFirstKeyOnAHeldPaneHandsTheQuestionBackAndIsSwallowedUntilReleased`.
#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn the_first_key_on_a_pane_that_holds_a_question_hands_it_back_and_never_reaches_the_program(cx: &mut TestAppContext) {
    // Kitty flags 3: a release that the program gets shows too
    let script = "stty -echo -icanon; printf '\\033[>3uready\\r\\n'; exec cat -v";
    let mut f = fixture(cx, script, config(""));
    f.wait_painted("ready");
    f.focus();
    let shared = f.view.read_with(f.cx, |view, _| Rc::clone(view.shared()));
    let handed_back = Rc::new(std::cell::Cell::new(0));
    let hold = holder(&shared, &handed_back);
    let press = |f: &mut Fixture<'_>, key: &str, repeat: bool| {
        let mut stroke = KeyStroke::new(&keystroke(key), &Source::Keystroke, false);
        if repeat {
            stroke.action = ngterm_core::ghostty_config::binds::KeyAction::Repeat;
        }
        let view = f.view.clone();
        f.cx.update(|window, cx| view.update(cx, |view, cx| view.key_down(&stroke, window, cx)))
    };
    let release = |f: &mut Fixture<'_>, key: &str| {
        f.cx.simulate_event(gpui_kit::KeyUpEvent {
            keystroke: keystroke(key),
        });
    };

    hold();
    f.events.borrow_mut().clear();
    assert!(press(&mut f, "escape", false));
    assert_eq!(handed_back.get(), 1);
    assert!(press(&mut f, "escape", true));
    release(&mut f, "escape");
    let typed = f
        .events
        .borrow()
        .iter()
        .any(|event| matches!(event, TerminalEvent::Keystroke(_)));
    assert!(!typed, "the key that hands back is no activity in the pane");
    press(&mut f, "x", false);
    release(&mut f, "x");
    f.wait_painted("120;1:3u");
    assert!(!f.painted().contains("^[[27"), "{}", f.painted());

    press(&mut f, "escape", false);
    release(&mut f, "escape");
    f.wait_painted("27;1:3u");
    assert_eq!(handed_back.get(), 1, "the next press is the program's");

    hold();
    press(&mut f, "super-j", false);
    assert_eq!(handed_back.get(), 1, "a chord with Command is the app's");
    shared.hold_keys(Some(KeyHold::every_key(|| {})));
    press(&mut f, "j", false);
    assert_eq!(handed_back.get(), 1, "a cover takes its key first");
}

/// Upstream keeps the Command chords for the app; ngterm's copy and paste have other chords on Linux and Windows.
#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_binding_that_sends_the_program_nothing_works_and_leaves_the_question(cx: &mut TestAppContext) {
    let binds = "keybind = ctrl+shift+c=copy_to_clipboard\nkeybind = ctrl+shift+v=paste_from_clipboard\n\
                 keybind = ctrl+b>c=select_all\nkeybind = ctrl+j=ignore\n";
    let mut f = fixture(cx, ECHO, config(binds));
    f.focus();
    let shared = f.view.read_with(f.cx, |view, _| Rc::clone(view.shared()));
    let handed_back = Rc::default();
    let hold = holder(&shared, &handed_back);

    hold();
    f.type_keys("ctrl-b c");
    assert!(f.selection().is_some_and(|text| text.contains("ready")));
    f.cx.write_to_clipboard(ClipboardItem::new_string("before".into()));
    f.type_keys("ctrl-shift-c");
    f.settle(|f| {
        let copied = f.cx.read_from_clipboard().and_then(|item| item.text());
        copied.is_some_and(|text| text.contains("ready"))
    });
    f.cx.write_to_clipboard(ClipboardItem::new_string("pasted".into()));
    f.type_keys("ctrl-shift-v");
    f.wait_painted("pasted");
    f.type_keys("ctrl-j");
    assert_eq!(handed_back.get(), 0, "each key was the app's");
    f.type_keys("a");
    assert_eq!(handed_back.get(), 1);
    f.type_keys("z");
    f.wait_painted("pastedz");
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_binding_that_has_input_for_the_program_gives_the_question_back_and_sends_nothing(cx: &mut TestAppContext) {
    let binds = "keybind = ctrl+g=text:one\nkeybind = ctrl+h=csi:5~\nkeybind = all:ctrl+j=esc:all\n\
                 keybind = unconsumed:ctrl+k=text:two\nkeybind = performable:ctrl+l=copy_to_clipboard\n\
                 keybind = ctrl+b>c=select_all\n";
    let mut f = fixture(cx, ECHO, config(binds));
    f.focus();
    let shared = f.view.read_with(f.cx, |view, _| Rc::clone(view.shared()));
    let handed_back = Rc::default();
    let hold = holder(&shared, &handed_back);

    // the last one breaks a sequence off, whose keys are then input
    for (count, keys) in (1..).zip(["ctrl-g", "ctrl-h", "ctrl-j", "ctrl-k", "ctrl-l", "ctrl-b x"]) {
        hold();
        f.type_keys(keys);
        assert_eq!(handed_back.get(), count, "{keys}");
    }
    f.type_keys("ctrl-g z");
    f.wait_painted("z");
    assert_eq!(f.painted().split_whitespace().collect::<Vec<_>>(), ["ready", "onez"]);
}

/// A key that stays down after its action has input for the program, and so have the queued keys of a sequence.
#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_repeat_and_a_command_chord_that_send_input_give_the_question_back_and_send_nothing(cx: &mut TestAppContext) {
    let binds = "keybind = ctrl+f=search:ready\nkeybind = performable:ctrl+l=end_search\n\
                 keybind = ctrl+b>c=select_all\nkeybind = ctrl+g=ignore\n";
    let script = "stty raw -echo; printf 'ready\\r\\n'; exec cat -v";
    let mut f = fixture(cx, script, config(binds));
    f.wait_painted("ready");
    f.focus();
    let shared = f.view.read_with(f.cx, |view, _| Rc::clone(view.shared()));
    let handed_back = Rc::default();
    let hold = holder(&shared, &handed_back);
    let press = |f: &mut Fixture<'_>, key: &str, action: KeyAction| {
        let mut stroke = KeyStroke::new(&keystroke(key), &Source::Keystroke, false);
        stroke.action = action;
        let view = f.view.clone();
        assert!(f.cx.update(|window, cx| view.update(cx, |view, cx| view.key_down(&stroke, window, cx))));
    };

    f.type_keys("ctrl-f");
    for (count, first, second, action) in [
        (1, "ctrl-l", "ctrl-l", KeyAction::Repeat),
        (2, "ctrl-b", "ctrl-b", KeyAction::Repeat),
        (3, "ctrl-b", "super-j", KeyAction::Press),
    ] {
        hold();
        press(&mut f, first, KeyAction::Press);
        assert_eq!(handed_back.get(), count - 1, "{first} is the terminal's");
        press(&mut f, second, action);
        assert_eq!(handed_back.get(), count, "{first} {second}");
        press(&mut f, second, KeyAction::Repeat);
    }
    hold();
    press(&mut f, "ctrl-g", KeyAction::Press);
    press(&mut f, "ctrl-g", KeyAction::Repeat);
    assert_eq!(handed_back.get(), 3, "a repeat with no input leaves the question");
    f.type_keys("a z");
    f.wait_painted("z");
    assert_eq!(f.painted().split_whitespace().collect::<Vec<_>>(), ["ready", "z"]);
}

/// The phone answered after the window's last sync, or the question came after it: only the core knows.
#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_key_is_consumed_only_if_a_question_really_went_back(cx: &mut TestAppContext) {
    let mut f = fixture(cx, ECHO, config(""));
    f.focus();
    let shared = f.view.read_with(f.cx, |view, _| Rc::clone(view.shared()));
    let handed_back = Rc::default();
    let hold = holder(&shared, &handed_back);

    shared.set_question_held(true);
    f.type_keys("a");
    f.wait_painted("a");
    assert_eq!(handed_back.get(), 0);

    hold();
    shared.set_question_held(false);
    f.type_keys("b c");
    f.wait_painted("c");
    assert_eq!(handed_back.get(), 1);
    assert!(!f.painted().contains('b'), "{}", f.painted());
}

/// An input method that types a plain key itself would send the program the key that must only hand the question back.
#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn on_macos_the_key_that_hands_a_question_back_goes_to_no_input_method(cx: &mut TestAppContext) {
    let mut f = fixture(cx, "stty -echo -icanon; printf 'ready\\r\\n'; exec cat", config(""));
    f.focus();
    let shared = f.view.read_with(f.cx, |view, _| Rc::clone(view.shared()));
    let input_method_first = |f: &mut Fixture<'_>| {
        let view = f.view.clone();
        f.cx.update(|window, cx| view.update(cx, |view, cx| view.accepts_text_input(window, cx)))
    };
    assert!(input_method_first(&mut f));

    holder(&shared, &Rc::default())();
    assert_eq!(input_method_first(&mut f), !cfg!(target_os = "macos"));
    shared.hold_keys(Some(KeyHold::every_key(|| {})));
    assert!(input_method_first(&mut f), "a cover takes its key first");
    shared.hold_keys(None);

    f.type_keys("1");
    assert!(input_method_first(&mut f), "the next press can start a composition");
    f.type_keys("2");
    f.wait_painted("2");
    assert!(!f.painted().contains('1'), "{}", f.painted());
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn text_of_an_input_method_hands_a_held_question_back_and_reaches_the_program(cx: &mut TestAppContext) {
    let mut f = fixture(cx, "stty -echo -icanon; printf 'ready\\r\\n'; exec cat", config(""));
    f.focus();
    let shared = f.view.read_with(f.cx, |view, _| Rc::clone(view.shared()));
    let handed_back = Rc::new(std::cell::Cell::new(0));
    let hold = holder(&shared, &handed_back);
    let mark = |f: &mut Fixture<'_>, text: &str| {
        let view = f.view.clone();
        f.cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.replace_and_mark_text_in_range(None, text, None, window, cx);
            });
        });
    };
    let commit = |f: &mut Fixture<'_>, text: &str| {
        let view = f.view.clone();
        f.cx.update(|window, cx| view.update(cx, |view, cx| view.replace_text_in_range(None, text, window, cx)));
    };

    hold();
    let dead_key = dead_key_press("alt-e", 26, "´", true);
    let view = f.view.clone();
    assert!(f.cx.update(|window, cx| view.update(cx, |view, cx| view.key_down(&dead_key, window, cx))));
    assert_eq!(handed_back.get(), 1, "a dead key is the first key");
    assert_eq!(shared.preedit(), None, "its accent does not stay on the screen");
    f.type_keys("e");
    f.wait_painted("e");

    hold();
    mark(&mut f, "");
    shared.hold_keys(Some(KeyHold::every_key(|| {})));
    mark(&mut f, "に");
    assert_eq!(
        handed_back.get(),
        1,
        "no text yet, then a cover that takes its key first"
    );
    shared.hold_keys(None);
    mark(&mut f, "に");
    assert_eq!(handed_back.get(), 2, "the first text of an input method");
    assert_eq!(shared.preedit().as_deref(), Some("に"));
    commit(&mut f, "日本");
    f.wait_painted("e日本");
    assert_eq!(handed_back.get(), 2);

    hold();
    commit(&mut f, "");
    shared.hold_keys(Some(KeyHold::every_key(|| {})));
    commit(&mut f, "covered");
    assert_eq!(handed_back.get(), 2, "no text, then a cover that takes its key first");
    shared.hold_keys(None);
    f.events.borrow_mut().clear();
    commit(&mut f, "語学");
    assert_eq!(handed_back.get(), 3, "text with no composition before it");
    f.wait_painted("e日本語学");
    let typed = f
        .events
        .borrow()
        .iter()
        .any(|event| matches!(event, TerminalEvent::Keystroke(_)));
    assert!(typed, "text that the program gets is activity in the pane");
}

/// A Ctrl+V binding that lets its key through still pastes on a remote pane, so a covered one refuses it too; a
/// binding that consumes it takes the pane over.
#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_ctrl_v_binding_that_lets_the_key_through_refuses_on_a_covered_remote_pane(cx: &mut TestAppContext) {
    let script = "stty raw -echo; printf 'ready\\r\\n'; exec cat -v";
    let mut f = fixture_host(cx, script, config(""), Some("remote".to_owned()));
    f.cx.write_to_clipboard(ClipboardItem::new_string("never-pasted".into()));
    f.focus();
    let shared = f.view.read_with(f.cx, |view, _| Rc::clone(view.shared()));
    let takeovers = Rc::new(std::cell::Cell::new(0));
    let counted = Rc::clone(&takeovers);
    shared.set_lead_covered(true);
    shared.hold_keys(Some(KeyHold::every_key(move || counted.set(counted.get() + 1))));
    for (bind, refuses) in [
        ("unconsumed:ctrl+v=text:x", true),
        ("performable:ctrl+v=copy_to_clipboard", true),
        ("unconsumed:ctrl+v=close_surface", true),
        ("ctrl+v=text:x", false),
        ("performable:ctrl+v=text:x", false),
        ("performable:ctrl+v=ignore", false),
        ("performable:unconsumed:ctrl+v=text:x", true),
        ("performable:ctrl+v=scroll_to_bottom", false),
        ("performable:ctrl+v=text:\\q", false),
    ] {
        f.terminal.update(f.cx, |terminal, cx| {
            terminal.set_config(config(&format!("keybind = {bind}\n")), cx);
        });
        f.events.borrow_mut().clear();
        let before = takeovers.get();
        f.type_keys("ctrl-v");
        run_queued(&f.terminal, f.cx);
        let refused = f.events.borrow().iter().any(|event| {
            matches!(event, TerminalEvent::Paste { notice: ngterm_core::paste_transfer::PasteNotice::Failed(reason), .. }
                if reason == super::paste::COVERED)
        });
        assert_eq!(refused, refuses, "{bind}: {:?}", f.events.borrow());
        assert_eq!(takeovers.get() - before, usize::from(!refuses), "{bind}");
    }
    assert!(!f.painted().contains("never-pasted"));
}

/// Ctrl+V on a remote pane copies an image-only clipboard to the origin and pastes the staged path as bracketed text,
/// even with Kitty paste events on, so the program never asks this machine's clipboard for it; a read-only terminal
/// sends nothing.
#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn remote_ctrl_v_copies_an_image_to_the_origin_and_pastes_its_path_as_bracketed_text(cx: &mut TestAppContext) {
    use std::sync::Arc;
    let origin = tempfile::tempdir().unwrap();
    let runner = Arc::new(super::paste::tests::Origin::new(origin.path().join("paste")));
    let script = "stty raw -echo; printf '\\033[?2004h\\033[?5522hready\\r\\n'; exec cat -v";
    let mut f = fixture_host(cx, script, config(""), Some("remote".to_owned()));
    let transfer = super::paste::PasteTransfer {
        staging_root: origin.path().join("unused"),
        runner: runner.clone(),
    };
    f.cx.update(|_, cx| cx.set_global(transfer));
    let png = gpui_kit::Image::from_bytes(gpui_kit::ImageFormat::Png, crate::app_icon::PNG.to_vec());
    f.cx.write_to_clipboard(ClipboardItem::new_image(&png));
    f.focus();
    let shared = f.view.read_with(f.cx, |view, _| Rc::clone(view.shared()));
    shared.set_readonly(true);
    f.type_keys("ctrl-v");
    run_queued(&f.terminal, f.cx);
    assert!(runner.ran().is_empty());
    shared.set_readonly(false);
    f.type_keys("ctrl-v");
    f.wait_painted("^[[201~");
    let painted = f.painted();
    assert!(painted.contains("^[[200~") && painted.contains(".png"), "{painted}");
    assert!(!painted.contains("^V"));
    assert_eq!(runner.ran().len(), 1);
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn remote_paste_prefers_text_when_the_clipboard_also_contains_an_image(cx: &mut TestAppContext) {
    let mut f = fixture_host(cx, ECHO, config(""), Some("unused-host".to_owned()));
    let mut item = ClipboardItem::new_image(&gpui_kit::Image::empty());
    item.entries
        .extend(ClipboardItem::new_string("text-before-image".to_owned()).entries);
    f.cx.write_to_clipboard(item);
    f.focus();
    f.type_keys("ctrl-v");
    f.wait_painted("text-before-image");
    assert!(!f.alert_open());
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn the_keymap_takes_its_chords_before_the_binds_and_the_binds_before_the_encoder(cx: &mut TestAppContext) {
    let mut f = fixture(cx, ECHO, config(""));
    let keymap_text = "command \"x\" ctrl+shift+b true\ncommand \"e\" ctrl+e true\n";
    let (keymap, _) = parse_keymap(keymap_text, &linux_defaults());
    keymap_dispatch::load_keymap(&keymap);
    let window = f.cx.update(|window, _| window.window_handle());
    keymap_dispatch::register_window(window, KeyOrigin::Window(uuid::Uuid::from_u128(1)));
    let _ = keymap_dispatch::take_fired();
    f.focus();

    // the keymap: a custom command and a built-in menu chord never reach the terminal
    f.type_keys("ctrl-shift-b ctrl-shift-t ctrl-e");
    let fired = keymap_dispatch::take_fired();
    let names: Vec<String> = fired
        .iter()
        .map(|fired| match fired {
            Fired::Command(CustomCommand { name, .. }) => name.clone(),
            Fired::Builtin(action) => action.name().to_owned(),
        })
        .collect();
    assert_eq!(names, ["x", "new_session", "e"]);
    // ghostty's binds: ngterm's physical select-all, performed, not encoded
    f.type_keys("ctrl-shift-a");
    f.settle(|f| f.pane().selection().is_some());
    // the encoder: everything else, legacy encoded (`cat -v` shows Ctrl+B's 0x02 as ^B)
    f.type_keys("x ctrl-b enter");
    f.wait_painted("x^B");
    // nothing the keymap or the binds took reached the program: the line holds exactly what was encoded
    let painted = f.painted();
    assert_eq!(painted.lines().nth(1), Some("x^B"), "{painted}");
    keymap_dispatch::unregister_window(window);
    // an unregistered window has no keymap: the chord is the terminal's
    f.type_keys("ctrl-e enter ctrl-shift-b enter");
    // Ghostty encodes Ctrl+Shift+letter unambiguously, as CSI 98;6u
    f.wait_painted("x^B\n^E\n^[[98;6u");
    let painted = f.painted();
    let lines: Vec<&str> = painted.lines().skip(1).take(3).collect();
    assert_eq!(lines, ["x^B", "^E", "^[[98;6u"]);
    assert!(keymap_dispatch::take_fired().is_empty());
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_composition_shows_at_the_cursor_and_its_commit_is_typed(cx: &mut TestAppContext) {
    let mut f = fixture(cx, "stty -echo -icanon; printf 'ready\\r\\n'; exec cat", config(""));
    f.focus();
    let view = f.view.clone();
    f.cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.replace_and_mark_text_in_range(None, "にほ", None, window, cx);
        });
    });
    let shared = f.view.read_with(f.cx, |view, _| Rc::clone(view.shared()));
    assert_eq!(shared.preedit().as_deref(), Some("にほ"));
    let marked =
        f.cx.update(|window, cx| view.update(cx, |view, cx| view.marked_text_range(window, cx)));
    assert_eq!(marked, Some(0..2));
    // a key while the input method composes is the input method's
    let composing = KeyStroke {
        composing: true,
        ..KeyStroke::new(&keystroke("a"), &Source::Keystroke, false)
    };
    let taken =
        f.cx.update(|window, cx| view.update(cx, |view, cx| view.key_down(&composing, window, cx)));
    assert!(!taken);
    // the candidate window sits at the cursor's cell
    let bounds = f.cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.bounds_for_range(
                0..1,
                gpui_kit::Bounds::new(point(px(0.), px(0.)), size(px(640.), px(480.))),
                window,
                cx,
            )
        })
    });
    #[cfg(target_os = "linux")]
    assert_eq!(bounds.map(|bounds| bounds.size), Some(size(px(1.), px(21.))));
    #[cfg(any(target_os = "macos", windows))]
    assert_eq!(bounds.map(|bounds| bounds.size), Some(size(px(10.), px(21.))));
    f.cx.update(|window, cx| view.update(cx, |view, cx| view.replace_text_in_range(None, "日本", window, cx)));
    f.wait_painted("日本");
    assert_eq!(shared.preedit(), None);
    f.cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.replace_and_mark_text_in_range(None, "x", None, window, cx);
            view.unmark_text(window, cx);
        });
    });
    assert_eq!(shared.preedit(), None);
    // a key after it reaches the program right behind the committed text: the abandoned `x` never went
    f.type_keys("z");
    f.wait_painted("z");
    let painted = f.painted();
    assert!(painted.contains("日本z"), "{painted}");
}

/// A terminal with the keyboard, where the input method composes "にほ".
fn composing(cx: &mut TestAppContext) -> (Fixture<'_>, Rc<super::Shared>) {
    let mut f = fixture(cx, "stty -echo -icanon; printf 'ready\\r\\n'; exec cat", config(""));
    f.cx.update(|window, _| window.activate_window());
    f.focus();
    let view = f.view.clone();
    let shared = view.read_with(f.cx, |view, _| Rc::clone(view.shared()));
    f.cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.replace_and_mark_text_in_range(None, "にほ", None, window, cx);
        });
    });
    (f, shared)
}

#[cfg(target_os = "macos")]
#[gpui_kit::test]
fn a_composition_is_typed_when_the_focus_leaves_and_stays_when_the_window_is_left(cx: &mut TestAppContext) {
    let (mut f, shared) = composing(cx);
    f.cx.deactivate_window();
    f.cx.update(|window, _| window.activate_window());
    f.cx.run_until_parked();
    assert_eq!(shared.preedit().as_deref(), Some("にほ"));
    f.cx.update(Window::blur);
    f.cx.run_until_parked();
    assert_eq!(shared.preedit(), None);
    f.wait_painted("にほ");
}

/// The loss of the focus is no key press: it must not take the lead of a covered pane or close a held exit.
#[cfg(target_os = "macos")]
#[gpui_kit::test]
fn a_composition_in_a_terminal_that_holds_its_keys_is_dropped_when_the_focus_leaves(cx: &mut TestAppContext) {
    let (mut f, shared) = composing(cx);
    let pressed = Rc::new(std::cell::Cell::new(0));
    let counted = Rc::clone(&pressed);
    shared.hold_keys(Some(KeyHold::input_key(move || counted.set(counted.get() + 1))));
    f.cx.update(Window::blur);
    f.cx.run_until_parked();
    assert_eq!(shared.preedit(), None);
    assert_eq!(pressed.get(), 0);
    shared.hold_keys(None);
    f.focus();
    f.type_keys("z");
    f.wait_painted("z");
    assert!(!f.painted().contains('に'), "{}", f.painted());
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn candidate_bounds_follow_preedit_changes_and_focus_reentry(cx: &mut TestAppContext) {
    let script = "stty -echo -icanon; printf 'ready'; dd bs=1 count=1 >/dev/null 2>&1; \
                  printf '\\033[3;8Hmoved'; exec cat";
    let mut f = fixture(cx, script, config(""));
    f.focus();
    let view = f.view.clone();
    let element = gpui_kit::Bounds::new(point(px(100.25), px(200.25)), size(px(640.), px(480.)));
    let candidate = |f: &mut Fixture<'_>, text: &str| {
        f.cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.replace_and_mark_text_in_range(None, text, None, window, cx);
                view.bounds_for_range(0..text.encode_utf16().count(), element, window, cx)
                    .unwrap()
            })
        })
    };
    let initial = candidate(&mut f, "に");
    assert_eq!(candidate(&mut f, "にほん"), initial);
    candidate(&mut f, "");
    f.cx.update(Window::blur);
    f.pane().write(b"x").unwrap();
    f.wait_painted("moved");
    f.focus();
    let moved = candidate(&mut f, "日本");
    #[cfg(target_os = "linux")]
    assert_eq!(
        moved,
        gpui_kit::Bounds::new(point(px(227.), px(244.)), size(px(1.), px(22.)))
    );
    #[cfg(any(target_os = "macos", windows))]
    assert_eq!(
        moved,
        gpui_kit::Bounds::new(point(px(222.25), px(244.25)), size(px(10.), px(21.)))
    );
    assert_ne!(moved, initial);
    assert_eq!(candidate(&mut f, "日本語"), moved);
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn drags_and_double_and_triple_clicks_select_and_copy_to_primary(cx: &mut TestAppContext) {
    let mut f = fixture(cx, "printf 'ready\\r\\nhello world\\r\\n'; exec sleep 30", config(""));
    f.wait_painted("hello world");
    // a drag from the first cell past the middle of the fifth
    f.cx.simulate_mouse_down(
        point(px(3.), Fixture::at(0, 1).y),
        MouseButton::Left,
        Modifiers::default(),
    );
    f.cx.simulate_mouse_move(
        point(px(2. + 4. * 10. + 8.), Fixture::at(0, 1).y),
        Some(MouseButton::Left),
        Modifiers::default(),
    );
    f.cx.simulate_mouse_up(
        point(px(2. + 4. * 10. + 8.), Fixture::at(0, 1).y),
        MouseButton::Left,
        Modifiers::default(),
    );
    assert_eq!(f.selection().as_deref(), Some("hello"));
    run_queued(&f.terminal, f.cx);
    let primary = f.cx.update(|_, cx| {
        super::selection_clipboard::read(ngterm_term::ClipboardLocation::Selection, cx).and_then(|item| item.text())
    });
    assert_eq!(primary.as_deref(), Some("hello"));
    // a single click clears it; a double click takes the word, a triple the line
    std::thread::sleep(Duration::from_millis(600));
    f.click(8, 1, Modifiers::default());
    assert_eq!(f.selection(), None);
    f.click(8, 1, Modifiers::default());
    assert_eq!(f.selection().as_deref(), Some("world"));
    f.click(8, 1, Modifiers::default());
    assert_eq!(f.selection().as_deref(), Some("hello world"));
    // Shift extends the selection a click sequence made, once the repeat interval passed (word by word after a
    // double click)
    std::thread::sleep(Duration::from_millis(600));
    f.click(1, 1, Modifiers::default());
    f.click(1, 1, Modifiers::default());
    assert_eq!(f.selection().as_deref(), Some("hello"));
    std::thread::sleep(Duration::from_millis(600));
    f.click(8, 1, Modifiers::shift());
    assert_eq!(f.selection().as_deref(), Some("hello world"));
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_double_click_selects_a_whole_url_only_while_urls_are_links(cx: &mut TestAppContext) {
    let script = "printf 'ready\\r\\nsee https://example.com/p\\r\\n'; exec sleep 30";
    let mut f = fixture(cx, script, config("link-url = false\n"));
    f.wait_painted("example.com/p");
    // `link-url = false`: the word under the pointer, as Ghostty's double click finds no link
    f.click(14, 1, Modifiers::default());
    f.click(14, 1, Modifiers::default());
    assert_eq!(f.selection().as_deref(), Some("//example.com/p"));
    f.terminal
        .update(f.cx, |terminal, cx| terminal.set_config(config(""), cx));
    std::thread::sleep(Duration::from_millis(600));
    f.click(14, 1, Modifiers::default());
    f.click(14, 1, Modifiers::default());
    assert_eq!(f.selection().as_deref(), Some("https://example.com/p"));
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_program_with_the_mouse_gets_clicks_and_shift_keeps_the_mouse_for_selecting(cx: &mut TestAppContext) {
    let script = "stty -echo -icanon; printf '\\033[?1000hready\\r\\nhello\\r\\n'; exec cat -v";
    let mut f = fixture(cx, script, config(""));
    f.click(0, 1, Modifiers::default());
    // X10-compatible encoding: ESC [ M, the button, then column and row + 33
    f.wait_painted("^[[M !\"");
    assert_eq!(f.selection(), None);
    std::thread::sleep(Duration::from_millis(600));
    let shift = Modifiers::shift();
    f.cx.simulate_mouse_down(Fixture::at(0, 1), MouseButton::Left, shift);
    f.cx.simulate_mouse_move(
        point(px(2. + 4. * 10. + 8.), Fixture::at(0, 1).y),
        Some(MouseButton::Left),
        shift,
    );
    f.cx.simulate_mouse_up(
        point(px(2. + 4. * 10. + 8.), Fixture::at(0, 1).y),
        MouseButton::Left,
        shift,
    );
    assert_eq!(f.selection().as_deref(), Some("hello"));
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn prompt_click_options_keep_tracked_releases_and_shift_selection(cx: &mut TestAppContext) {
    // Ghostty v1.4.0, Surface.maybePromptClick: a tracked press resets the click count to zero, so its release
    // must reach the program rather than becoming a prompt click. Keep the cursor at the prompt while recording
    // raw input separately: echoing reports back through the terminal would move it out of the prompt.
    for option in ["click_events=1", "click_events=2", "cl=line"] {
        let script = format!(
            "stty raw -echo; printf 'ready\\r\\n\\033[?1000h\\033[?1006h\\033]133;A;{option}\\007hello\\033]133;B\\007'; \
             exec cat > mouse-input"
        );
        let mut f = fixture(cx, &script, config("cursor-click-to-move = true\n"));
        f.wait_painted("hello");
        let captured = f.dir.path().join("mouse-input");
        let report = b"\x1b[<0;3;2M\x1b[<0;3;2m";
        // Both clicks of a double click send their own complete pair at the one-based cell (3, 2).
        f.click(2, 1, Modifiers::default());
        f.click(2, 1, Modifiers::default());
        assert_eq!(f.selection(), None, "{option}");

        let shift = Modifiers::shift();
        f.cx.simulate_mouse_down(Fixture::at(0, 1), MouseButton::Left, shift);
        let end = point(px(2. + 4. * 10. + 8.), Fixture::at(0, 1).y);
        f.cx.simulate_mouse_move(end, Some(MouseButton::Left), shift);
        f.cx.simulate_mouse_up(end, MouseButton::Left, shift);
        assert_eq!(f.selection().as_deref(), Some("hello"), "{option}");

        // A following key is a queue barrier: after it arrives we can assert the entire byte stream, including
        // the absence of prompt replacement bytes or Shift-selection reports.
        f.type_keys("x");
        let mut expected = report.repeat(2);
        expected.push(b'x');
        f.settle(|_| std::fs::read(&captured).is_ok_and(|bytes| bytes.len() >= expected.len()));
        assert_eq!(std::fs::read(&captured).unwrap(), expected, "{option}");
    }
}

/// A shell's prompt with `options` on row 1, `$ ` and the input `hello`, its own input going to the file `input`.
fn prompt_script(options: &str) -> String {
    format!(
        "stty raw -echo; printf 'ready\\r\\n\\033]133;A;{options}\\007$ \\033]133;B\\007he\\033]8;;https://osc8.test/x\\033\\\\ll\\033]8;;\\033\\\\o'; \
         exec cat > input"
    )
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_click_at_a_prompt_moves_the_shells_cursor_when_the_config_says_so(cx: &mut TestAppContext) {
    let on = "cursor-click-to-move = true\n";
    for (options, extra, expected) in [
        ("cl=line", on, "\x1b[D\x1b[D\x1b[D\x1b[Dx"),
        ("click_events=1", on, "\x1b[<0;4;2Mx"),
        ("click_events=2", on, "\x1b[<0;4;1Mx"),
        ("cl=line", "", "x"),
    ] {
        let mut f = fixture(cx, &prompt_script(options), config(extra));
        f.wait_painted("hello");
        f.activate();
        f.focus();
        f.click(3, 1, Modifiers::default());
        assert_eq!(f.program_input(), expected, "{options} {extra}");
    }
}

/// A terminal over a row with a context menu, as the sidebar's rows have.
struct OverMenuRow {
    view: Entity<TerminalView>,
}

impl Render for OverMenuRow {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let row = div().id("row").h(px(40.)).debug_selector(|| "row".to_owned());
        div()
            .size_full()
            .child(div().h(px(200.)).child(self.view.clone()))
            .child(row.context_menu(|menu, _, _| menu.item(PopupMenuItem::new("item"))))
    }
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_click_that_gives_the_terminal_the_keyboard_leaves_the_shells_cursor(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().unwrap();
    let on = config("cursor-click-to-move = true\n");
    let terminal = new_terminal(cx, "over-menu", &prompt_script("cl=line"), dir.path(), on);
    let end = super::QuitAtEnd(cx.clone());
    let (root, cx) = cx.add_window_view(|_, cx| OverMenuRow {
        view: cx.new(|cx| TerminalView::new(&terminal, ViewRole::Owner, cx)),
    });
    cx.simulate_scale_factor_change(1.0);
    cx.simulate_resize(size(px(640.), px(480.)));
    let view = root.read_with(cx, |root, _| root.view.clone());
    let events = Events::default();
    let mut f = Fixture {
        terminal,
        view,
        events,
        cx,
        dir,
        _end: end,
    };
    f.wait_painted("hello");
    f.activate();
    f.focus();
    let row = f.cx.debug_bounds("row").unwrap().center();
    f.cx.simulate_mouse_down(row, MouseButton::Right, Modifiers::default());
    f.cx.simulate_mouse_up(row, MouseButton::Right, Modifiers::default());
    f.cx.run_until_parked();
    let focus = f.view.read_with(f.cx, |view, _| view.focus.clone());
    assert!(!f.cx.update(|window, _| focus.is_focused(window)), "the menu has it");
    // the first click closes the menu, which gives the keyboard back; the next one is at the prompt
    f.click(6, 1, Modifiers::default());
    f.click(3, 1, Modifiers::default());
    assert_eq!(f.program_input(), "\x1b[D\x1b[D\x1b[D\x1b[Dx");
}

/// When a press arrives, compared to the change of the window that comes with it.
#[derive(Clone, Copy, Debug)]
enum PressAt {
    /// Before the system tells of the activation.
    Inactive,
    /// After the window is active, or inactive, and before its next frame.
    Change { active: bool },
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_click_that_activates_the_window_leaves_the_shells_cursor(cx: &mut TestAppContext) {
    for press_at in [
        PressAt::Inactive,
        PressAt::Change { active: true },
        PressAt::Change { active: false },
    ] {
        let on = config("cursor-click-to-move = true\n");
        let mut f = fixture(cx, &prompt_script("cl=line"), on);
        f.wait_painted("hello");
        f.activate();
        f.focus();
        let at = Fixture::at(6, 1);
        match press_at {
            PressAt::Inactive => {
                f.cx.deactivate_window();
                f.cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::default());
            }
            PressAt::Change { active } => {
                if active {
                    f.cx.deactivate_window();
                }
                let press = left_press(at, false);
                let presses = f.view.update_in(f.cx, |_, window, cx| {
                    cx.observe_window_activation(window, move |_, window, cx| {
                        assert_eq!(window.is_window_active(), active);
                        let press = press.clone();
                        window.defer(cx, move |window, cx| {
                            window.dispatch_event(press.to_platform_input(), cx);
                        });
                    })
                });
                if active {
                    f.activate();
                } else {
                    f.cx.deactivate_window();
                }
                drop(presses);
            }
        }
        f.activate();
        f.cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::default());
        f.click(3, 1, Modifiers::default());
        assert_eq!(f.program_input(), "\x1b[D\x1b[D\x1b[D\x1b[Dx", "{press_at:?}");
    }
}

fn left_press(position: Point<Pixels>, first_mouse: bool) -> MouseDownEvent {
    MouseDownEvent {
        button: MouseButton::Left,
        position,
        modifiers: Modifiers::default(),
        click_count: 1,
        first_mouse,
    }
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn only_macos_tells_which_press_activates_the_window(cx: &mut TestAppContext) {
    let mut f = fixture(cx, &prompt_script("cl=line"), config("cursor-click-to-move = true\n"));
    f.wait_painted("hello");
    f.activate();
    f.focus();
    let at = Fixture::at(3, 1);
    f.cx.simulate_event(left_press(at, true));
    f.cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::default());
    let expected = if cfg!(target_os = "macos") {
        "x"
    } else {
        "\x1b[D\x1b[D\x1b[D\x1b[Dx"
    };
    assert_eq!(f.program_input(), expected);
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_drag_a_link_and_read_only_mode_leave_the_shells_cursor(cx: &mut TestAppContext) {
    let mut f = fixture(cx, &prompt_script("cl=line"), config("cursor-click-to-move = true\n"));
    f.wait_painted("hello");
    f.activate();
    f.focus();
    let (from, to) = (
        Fixture::at(2, 1),
        point(Fixture::at(6, 1).x + px(4.), Fixture::at(6, 1).y),
    );
    f.cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
    f.cx.simulate_mouse_move(to, Some(MouseButton::Left), Modifiers::default());
    f.cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::default());
    assert_eq!(f.selection().as_deref(), Some("hello"));
    f.click(4, 1, Modifiers::control());
    f.cx.run_until_parked();
    assert_eq!(opened_links(&f), [open_osc8("https://osc8.test/x", false)]);
    let shared = f.view.read_with(f.cx, |view, _| Rc::clone(view.shared()));
    shared.set_readonly(true);
    f.click(2, 1, Modifiers::default());
    shared.set_readonly(false);
    assert_eq!(f.program_input(), "x");
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn the_wheel_scrolls_the_viewport_back(cx: &mut TestAppContext) {
    let script = "i=0; while [ $i -lt 60 ]; do echo line-$i; i=$((i+1)); done; printf ready; exec sleep 30";
    let mut f = fixture(cx, script, config(""));
    assert!(!f.painted().contains("line-30"));
    f.cx.simulate_event(ScrollEvent {
        position: Fixture::at(3, 3),
        // one notch up, as GPUI's Linux backends hand it (three lines)
        delta: ScrollDelta::Lines(point(0., 3. * 4.)),
        ..ScrollEvent::default()
    });
    f.wait_painted("line-30");
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn the_wheel_scrolls_after_typing_with_the_pointer_still(cx: &mut TestAppContext) {
    // a key press leaves GPUI's input modality on the keyboard, and a wheel turned without moving the pointer first
    // must still scroll
    let script = "i=0; while [ $i -lt 60 ]; do echo line-$i; i=$((i+1)); done; printf ready; exec sleep 30";
    let mut f = fixture(cx, script, config(""));
    f.cx.simulate_mouse_move(Fixture::at(3, 3), None, Modifiers::default());
    f.type_keys("x");
    assert!(!f.painted().contains("line-30"));
    f.cx.simulate_event(ScrollEvent {
        position: Fixture::at(3, 3),
        delta: ScrollDelta::Lines(point(0., 3. * 4.)),
        ..ScrollEvent::default()
    });
    f.wait_painted("line-30");
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_ctrl_click_on_a_link_opens_it_through_the_link_route(cx: &mut TestAppContext) {
    let script = "printf 'ready\\r\\nsee \\033]8;;https://osc8.test/x\\033\\\\here\\033]8;;\\033\\\\ or https://example.com/p'; exec sleep 30";
    let mut f = fixture(cx, script, config(""));
    f.wait_painted("example.com/p");
    // hovering without Ctrl shows nothing; with Ctrl the hyperlink is live and underlined
    f.cx.simulate_mouse_move(Fixture::at(5, 1), None, Modifiers::default());
    assert!(f.view.read_with(f.cx, |view, _| view.hovered_link().is_none()));
    f.cx.simulate_mouse_move(Fixture::at(5, 1), None, Modifiers::control());
    let hovered = f
        .view
        .read_with(f.cx, |view, _| view.hovered_link().cloned())
        .expect("a live link");
    assert_eq!(
        (hovered.url.as_str(), hovered.cells.as_slice()),
        ("https://osc8.test/x", &[(1, 4, 7)][..])
    );
    assert_eq!(f.view.read_with(f.cx, |view, _| view.link.clone()), [(1, 4, 7)]);
    // the hovered link is what `copy_url_to_clipboard` copies
    let shared = f.view.read_with(f.cx, |view, _| Rc::clone(view.shared()));
    assert_eq!(shared.hovered_url().as_deref(), Some("https://osc8.test/x"));
    let mut surface = super::TerminalSurface::new(Rc::clone(&shared));
    assert!(ngterm_host::Surface::binding_action(
        &mut surface,
        "copy_url_to_clipboard"
    ));
    run_queued(&f.terminal, f.cx);
    let copied = f.cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(copied.as_deref(), Some("https://osc8.test/x"));
    f.click(5, 1, Modifiers::control());
    f.cx.run_until_parked();
    assert!(f.events.borrow().contains(&open_osc8("https://osc8.test/x", false)));
    // a detected URL, the same way
    f.cx.simulate_mouse_move(Fixture::at(20, 1), None, Modifiers::control());
    f.click(20, 1, Modifiers::control());
    f.cx.run_until_parked();
    assert!(f.events.borrow().contains(&open_url("https://example.com/p", false)));
    // the default route hands a web link to the platform's opener (the test platform only records it)
    f.cx.update(|_, cx| {
        links::follow_link("https://example.com/p", LinkOpenMode::Browser, ClickOrigin::Quick, cx);
        links::follow_link("javascript:alert(1)", LinkOpenMode::Browser, ClickOrigin::Quick, cx);
    });
    assert_eq!(f.cx.opened_url().as_deref(), Some("https://example.com/p"));
}

/// A press looks the link up in the terminal as it is now, not in the frame drawn last or at the last move: text that
/// changes under a still pointer opens its new link, before the view draws it too. This is ngterm's own: Ghostty opens
/// a link only when a move or a modifier change found it first.
#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_ctrl_click_under_a_still_pointer_opens_the_link_printed_there_since(cx: &mut TestAppContext) {
    let script = "stty -echo; printf 'ready\\r\\n'; read l; \
                  printf '\\033]8;;https://osc8.test/x\\033\\\\osc8-link-here\\033]8;;\\033\\\\'; read l; \
                  printf '\\033[2K\\rhttps://example.com/third'; read l; printf '\\033[2K\\rblank'; read l; \
                  printf '\\033[2K\\rhttps://example.com/fourth'; read l; printf '\\033[2K\\rgone'; exec sleep 30";
    let mut f = fixture(cx, script, config(""));
    f.wait_painted("ready");
    f.focus();
    f.cx.simulate_mouse_move(Fixture::at(3, 1), None, Modifiers::default());
    // an OSC 8 link where nothing was, the press alone carrying Ctrl
    f.next_line_unpainted("osc8-link-here");
    f.click(3, 1, Modifiers::control());
    f.cx.run_until_parked();
    assert_eq!(opened_links(&f).last(), Some(&open_osc8("https://osc8.test/x", false)));
    // a URL where the OSC 8 link was, Ctrl pressed before the view draws it
    f.cx.simulate_modifiers_change(Modifiers::default());
    f.next_line_unpainted("example.com/third");
    f.cx.simulate_modifiers_change(Modifiers::control());
    f.click(3, 1, Modifiers::control());
    f.cx.run_until_parked();
    assert_eq!(
        opened_links(&f).last(),
        Some(&open_url("https://example.com/third", false))
    );
    // Ctrl held over a cell with no link, then a URL there, drawn before the press
    f.next_line_unpainted("blank");
    f.wait_painted("blank");
    f.cx.simulate_modifiers_change(Modifiers::default());
    f.cx.simulate_modifiers_change(Modifiers::control());
    assert!(f.view.read_with(f.cx, |view, _| view.hovered_link().is_none()));
    f.cx.activate_a11y();
    f.next_line_unpainted("example.com/fourth");
    f.wait_painted("example.com/fourth");
    // the frame that draws the URL draws its label too
    assert_eq!(drawn_label(&mut f).as_deref(), Some("https://example.com/fourth"));
    let hovered = |f: &Fixture<'_>| {
        f.view
            .read_with(f.cx, |view, _| view.hovered_link().map(|link| link.url.clone()))
    };
    assert_eq!(hovered(&f).as_deref(), Some("https://example.com/fourth"));
    f.click(3, 1, Modifiers::control());
    f.cx.run_until_parked();
    assert_eq!(
        opened_links(&f).last(),
        Some(&open_url("https://example.com/fourth", false))
    );
    assert_eq!(opened_links(&f).len(), 3);
    // the link drawn over goes from under the still pointer
    f.next_line_unpainted("gone");
    f.wait_painted("gone");
    assert_eq!(hovered(&f), None);
}

/// A view hidden under a still pointer with Ctrl held misses its terminal's output; shown again, it underlines the link
/// that the output put under the pointer, not the one it hovered before.
#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_view_shown_again_hovers_the_link_printed_while_it_was_hidden(cx: &mut TestAppContext) {
    let script = "stty -echo; printf 'ready\\r\\n'; read l; printf 'https://example.com/old'; read l; \
                  printf '\\033[2K\\rhttps://example.com/new'; exec sleep 30";
    let mut f = fixture(cx, script, config(""));
    f.focus();
    f.next_line_unpainted("example.com/old");
    f.wait_painted("example.com/old");
    f.cx.simulate_mouse_move(Fixture::at(3, 1), None, Modifiers::control());
    let hovered = |f: &Fixture<'_>| {
        f.view
            .read_with(f.cx, |view, _| view.hovered_link().map(|link| link.url.clone()))
    };
    assert_eq!(hovered(&f).as_deref(), Some("https://example.com/old"));
    f.view.update(f.cx, |view, cx| view.set_shown(false, cx));
    f.next_line_unpainted("example.com/new");
    f.cx.run_until_parked();
    f.view.update(f.cx, |view, cx| view.set_shown(true, cx));
    assert_eq!(hovered(&f).as_deref(), Some("https://example.com/new"));
}

/// A double click on a URL, a context-menu right click and a HUD click find the link in the terminal as it is now,
/// before the view draws it.
#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn the_other_link_lookups_read_the_terminal_before_the_view_draws_it(cx: &mut TestAppContext) {
    let script = "stty -echo; printf 'ready\\r\\n'; read l; printf 'see https://example.com/a'; read l; \
                  printf '\\033[2K\\rplain words only'; read l; printf '\\033[2K\\rsee https://example.com/b'; read l; \
                  printf '\\033[2K\\rsee https://example.com/c'; exec sleep 30";
    // a long repeat interval: the second press waits on the shell to print the URL
    let mut f = fixture(
        cx,
        script,
        config("right-click-action = context-menu\nclick-repeat-interval = 5000\n"),
    );
    f.wait_painted("ready");
    f.focus();
    // the second press of a double click on a URL drawn over a blank row
    f.click(14, 1, Modifiers::default());
    f.next_line_unpainted("example.com/a");
    f.click(14, 1, Modifiers::default());
    assert_eq!(f.selection().as_deref(), Some("https://example.com/a"));
    // a right click on a URL drawn over plain words, after a press far from the double click ends its chain
    f.click(0, 0, Modifiers::default());
    assert_eq!(f.selection(), None);
    f.next_line_unpainted("plain words");
    f.wait_painted("plain words");
    f.next_line_unpainted("example.com/b");
    f.cx.simulate_mouse_down(Fixture::at(14, 1), MouseButton::Right, Modifiers::control());
    f.cx.simulate_mouse_up(Fixture::at(14, 1), MouseButton::Right, Modifiers::control());
    run_queued(&f.terminal, f.cx);
    assert_eq!(f.selection().as_deref(), Some("https://example.com/b"));
    // a HUD click on a URL drawn over another one
    f.next_line_unpainted("example.com/c");
    let bounds = gpui_kit::Bounds::new(point(px(0.), px(0.)), size(px(640.), px(480.)));
    let view = f.view.clone();
    f.cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.open_link_under(Fixture::at(14, 1), bounds, Modifiers::control(), cx);
        });
    });
    f.cx.run_until_parked();
    assert_eq!(opened_links(&f).last(), Some(&open_url("https://example.com/c", false)));
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn read_only_mode_keeps_the_users_input_from_the_program(cx: &mut TestAppContext) {
    let script = "stty -echo -icanon; printf '\\033[?1000hready\\r\\nhello\\r\\n'; exec cat -v";
    let mut f = fixture(cx, script, config(""));
    f.wait_painted("hello");
    f.focus();
    let shared = f.view.read_with(f.cx, |view, _| Rc::clone(view.shared()));
    shared.set_readonly(true);
    // keys, input-method text and the primary selection's paste stay out; a click selects instead of reporting
    f.type_keys("x");
    let view = f.view.clone();
    f.cx.update(|window, cx| view.update(cx, |view, cx| view.replace_text_in_range(None, "y", window, cx)));
    f.cx.update(|_, cx| {
        super::selection_clipboard::write(
            ngterm_term::ClipboardLocation::Selection,
            ClipboardItem::new_string("p".into()),
            cx,
        );
    });
    f.cx.simulate_mouse_down(Fixture::at(1, 1), MouseButton::Middle, Modifiers::default());
    f.cx.simulate_mouse_up(Fixture::at(1, 1), MouseButton::Middle, Modifiers::default());
    f.click(1, 1, Modifiers::default());
    f.click(1, 1, Modifiers::default());
    assert_eq!(f.selection().as_deref(), Some("hello"));
    shared.set_readonly(false);
    f.type_keys("z");
    f.wait_painted("z");
    let painted = f.painted();
    // only the key typed after read-only mode ended reached `cat -v`
    assert!(painted.trim_end().ends_with("hello\nz"), "{painted}");
    assert!(!painted.contains("^[[M"), "no mouse report: {painted}");
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn focus_reports_follow_the_view_and_its_window(cx: &mut TestAppContext) {
    let script = "stty -echo -icanon; printf '\\033[?1004hready\\r\\n'; exec cat -v";
    let mut f = fixture(cx, script, config(""));
    // the state the terminal starts in is no change: nothing is reported until the focus moves
    f.activate();
    f.focus();
    f.wait_painted("^[[I");
    assert!(!f.painted().contains("^[[O"), "{}", f.painted());
    f.cx.update(Window::blur);
    f.wait_painted("^[[I^[[O");
}

/// `printf` of an OSC 52 write of `text` (already base64).
fn osc52_write(base64: &str) -> String {
    format!("printf '\\033]52;c;{base64}\\007'")
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn clipboard_writes_ask_and_a_session_choice_is_remembered(cx: &mut TestAppContext) {
    // each write waits for a line, so each gets its own prompt
    let script = format!(
        "stty -echo; printf 'ready'; read _; {}; read _; {}; read _; {}; exec sleep 30",
        osc52_write("Zmlyc3Q="),
        osc52_write("c2Vjb25k"),
        osc52_write("dGhpcmQ=")
    );
    let mut f = fixture(cx, &script, config("clipboard-write = ask\n"));
    f.cx.write_to_clipboard(ClipboardItem::new_string("before".into()));
    let clipboard = |f: &mut Fixture<'_>| f.cx.read_from_clipboard().and_then(|item| item.text());

    f.pane().write(b"\n").unwrap();
    f.settle(Fixture::alert_open);
    f.answer_alert("Deny", false);
    f.cx.run_until_parked();
    assert_eq!(clipboard(&mut f).as_deref(), Some("before"));

    f.pane().write(b"\n").unwrap();
    f.settle(Fixture::alert_open);
    f.answer_alert("Allow", true);
    f.settle(|f| clipboard(f).as_deref() == Some("second"));

    f.pane().write(b"\n").unwrap();
    f.settle(|f| clipboard(f).as_deref() == Some("third"));
    assert!(!f.alert_open(), "remembered for the session");
    let decision =
        f.cx.update(|_, cx| cx.global::<super::ClipboardPrompts>().decision(ClipboardAccess::Write));
    assert_eq!(decision, ClipboardDecision::Allow);
}

/// A shell loop reading the program's own OSC 52 read reply, up to its BEL, into `$DIR/<name>`.
fn osc52_read(name: &str) -> String {
    format!(
        "printf '\\033]52;c;?\\007'; : > {name}; bel=$(printf '\\007'); \
         while c=$(dd bs=1 count=1 2>/dev/null); do printf %s \"$c\" >> {name}; [ \"$c\" = \"$bel\" ] && break; done"
    )
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn clipboard_reads_ask_by_default_and_are_answered_either_way(cx: &mut TestAppContext) {
    // the second request's answer, if any, is shown by `cat -v` after `done`: the pane reads nothing past a request
    // until it is answered
    let script = format!(
        "stty -echo -icanon min 1; printf 'ready'; dd bs=1 count=1 >/dev/null 2>&1; {}; \
         dd bs=1 count=1 >/dev/null 2>&1; printf '\\033]52;c;?\\007'; printf done; exec cat -v",
        osc52_read("allowed"),
    );
    let mut f = fixture(cx, &script, config(""));
    let dir = f.dir.path().to_owned();
    f.cx.write_to_clipboard(ClipboardItem::new_string("hi".into()));
    let read = |name: &str| std::fs::read_to_string(dir.join(name)).unwrap_or_default();

    f.pane().write(b"x").unwrap();
    f.settle(Fixture::alert_open);
    let (heading, _) = super::prompt_text(ClipboardAccess::Read);
    let shown = f.cx.update(|window, cx| {
        crate::modal::front_alert(window.window_handle(), cx).map(|alert| alert.read(cx).spec().heading.clone())
    });
    assert_eq!(shown.as_deref(), Some(heading));
    f.answer_alert("Allow", false);
    f.settle(|_| read("allowed").ends_with('\u{7}'));
    assert!(read("allowed").contains("aGk="), "{:?}", read("allowed"));

    f.pane().write(b"x").unwrap();
    f.settle(Fixture::alert_open);
    f.answer_alert("Deny", false);
    f.wait_painted("done");
    std::thread::sleep(Duration::from_millis(200));
    f.cx.run_until_parked();
    let painted = f.painted();
    assert!(!painted.contains("aGk="), "{painted}");
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn releasing_a_lone_modifier_puts_out_the_link_it_lit(cx: &mut TestAppContext) {
    let script = "printf 'ready\\r\\nsee https://example.com/p'; exec sleep 30";
    let mut f = fixture(cx, script, config(""));
    f.wait_painted("example.com/p");
    f.focus();
    f.cx.simulate_mouse_move(Fixture::at(8, 1), None, Modifiers::default());
    f.cx.simulate_modifiers_change(Modifiers::control());
    assert!(
        f.view.read_with(f.cx, |view, _| view.hovered_link().is_some()),
        "Ctrl lit it"
    );
    // GPUI hands the lone Ctrl's release out as a `control` keystroke: it must reach the modifier listeners
    f.cx.simulate_modifiers_change(Modifiers::default());
    assert!(
        f.view.read_with(f.cx, |view, _| view.hovered_link().is_none()),
        "released"
    );
    f.click(8, 1, Modifiers::default());
    f.cx.run_until_parked();
    assert!(
        !f.events
            .borrow()
            .iter()
            .any(|event| matches!(event, TerminalEvent::OpenUrl { .. })),
        "a plain click opens nothing"
    );
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_link_opens_after_a_drag_selection(cx: &mut TestAppContext) {
    let script = "printf '\\033[?1000hready\\r\\nhello world\\r\\nhttps://example.com/p'; exec sleep 30";
    let mut f = fixture(cx, script, config(""));
    f.wait_painted("example.com/p");
    for (capture, modifiers) in [(false, Modifiers::control()), (true, CTRL_SHIFT), (true, SUPER_SHIFT)] {
        f.pane().set_mouse_reporting(capture);
        assert_eq!(f.pane().mouse_tracking(), capture);
        let selection_modifiers = Modifiers {
            shift: capture,
            ..Modifiers::default()
        };
        f.cx.simulate_mouse_down(Fixture::at(0, 1), MouseButton::Left, selection_modifiers);
        f.cx.simulate_mouse_move(Fixture::at(4, 1), Some(MouseButton::Left), selection_modifiers);
        f.cx.simulate_mouse_up(Fixture::at(4, 1), MouseButton::Left, selection_modifiers);
        assert!(f.selection().is_some());
        f.events.borrow_mut().clear();

        f.cx.simulate_mouse_move(Fixture::at(2, 2), None, modifiers);
        f.cx.simulate_mouse_down(Fixture::at(2, 2), MouseButton::Left, modifiers);
        assert!(
            f.view.read_with(f.cx, |view, _| view.hovered_link().is_some()),
            "capture={capture}, modifiers={modifiers:?}"
        );
        f.cx.simulate_mouse_up(Fixture::at(2, 2), MouseButton::Left, modifiers);
        f.cx.run_until_parked();
        assert_eq!(opened_links(&f), [open_url("https://example.com/p", false)]);
    }
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_link_opens_at_the_cell_where_a_drag_ends(cx: &mut TestAppContext) {
    let script = "printf '\\033[?1000hready\\r\\nhello world\\r\\nhttps://example.com/p'; exec sleep 30";
    let mut f = fixture(cx, script, config(""));
    f.wait_painted("example.com/p");
    for (capture, modifiers) in [
        (false, Modifiers::control()),
        (
            false,
            Modifiers {
                shift: false,
                ..SUPER_SHIFT
            },
        ),
        (true, CTRL_SHIFT),
        (true, SUPER_SHIFT),
    ] {
        f.pane().set_mouse_reporting(capture);
        assert_eq!(f.pane().mouse_tracking(), capture);
        f.events.borrow_mut().clear();
        f.cx.simulate_mouse_down(Fixture::at(0, 1), MouseButton::Left, modifiers);
        f.cx.simulate_mouse_move(Fixture::at(1, 2), Some(MouseButton::Left), modifiers);
        f.cx.simulate_mouse_move(Fixture::at(2, 2), Some(MouseButton::Left), modifiers);
        f.cx.simulate_mouse_up(Fixture::at(2, 2), MouseButton::Left, modifiers);
        f.cx.run_until_parked();
        assert!(f.selection().is_some());
        assert!(opened_links(&f).is_empty());

        f.cx.simulate_mouse_down(Fixture::at(2, 2), MouseButton::Left, modifiers);
        f.cx.simulate_mouse_up(Fixture::at(2, 2), MouseButton::Left, modifiers);
        f.cx.run_until_parked();
        assert_eq!(
            opened_links(&f),
            [open_url("https://example.com/p", false)],
            "capture={capture}, modifiers={modifiers:?}"
        );
    }
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn links_open_with_ctrl_shift_while_the_program_has_the_mouse(cx: &mut TestAppContext) {
    let script = "stty -echo -icanon; printf '\\033[?1000hready\\r\\nsee https://example.com/p\\r\\n'; exec cat -v";
    let mut f = fixture(cx, script, config(""));
    f.wait_painted("example.com/p");
    let ctrl_shift = Modifiers {
        control: true,
        shift: true,
        ..Modifiers::default()
    };
    f.cx.simulate_mouse_move(Fixture::at(8, 1), None, ctrl_shift);
    let hovered = f
        .view
        .read_with(f.cx, |view, _| view.hovered_link().map(|link| link.url.clone()));
    assert_eq!(hovered.as_deref(), Some("https://example.com/p"));
    f.click(8, 1, ctrl_shift);
    f.cx.run_until_parked();
    assert!(f.events.borrow().contains(&open_url("https://example.com/p", false)));
    assert!(!f.painted().contains("^[[M"), "Shift kept the click from the program");
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn mouse_capture_blocks_every_link_kind_until_shift(cx: &mut TestAppContext) {
    let script = "stty raw -echo; printf '\\033[?1000h\\033[?1006hready\\r\\nhttps://example.com/p\\r\\n\\033]8;;https://osc8.test/x\\033\\\\web\\033]8;;\\033\\\\\\r\\n./notes.md\\r\\n\\033]8;;ngterm://session/00000000-0000-0000-0000-000000000007\\033\\\\session\\033]8;;\\033\\\\'; exec cat > mouse-input";
    let mut f = fixture(cx, script, config(""));
    f.wait_painted("session");
    f.focus();
    let captured = f.dir.path().join("mouse-input");
    let mut expected = Vec::new();
    for row in 1..=4 {
        let chord = if row % 2 == 0 { SUPER_SHIFT } else { CTRL_SHIFT };
        let plain = Modifiers { shift: false, ..chord };
        let code = if plain.control { 16 } else { 0 };
        f.cx.simulate_mouse_move(Fixture::at(2, row), None, Modifiers::default());
        f.cx.simulate_modifiers_change(plain);
        assert!(f.view.read_with(f.cx, |view, _| view.hovered_link().is_none()));
        f.click(2, row, plain);
        f.cx.run_until_parked();
        assert_eq!(opened_links(&f).len(), usize::from(row - 1));
        expected.extend_from_slice(format!("\x1b[<{code};3;{}M\x1b[<{code};3;{}m", row + 1, row + 1).as_bytes());

        f.cx.simulate_modifiers_change(chord);
        assert!(f.view.read_with(f.cx, |view, _| view.hovered_link().is_some()));
        f.click(2, row, chord);
        f.cx.run_until_parked();
        assert_eq!(opened_links(&f).len(), usize::from(row));
        f.cx.simulate_modifiers_change(plain);
        assert!(f.view.read_with(f.cx, |view, _| view.hovered_link().is_none()));
    }
    f.type_keys("x");
    expected.push(b'x');
    f.settle(|_| std::fs::read(&captured).is_ok_and(|bytes| bytes.ends_with(b"x")));
    assert_eq!(std::fs::read(captured).unwrap(), expected);
    assert_eq!(
        opened_links(&f),
        [
            open_url("https://example.com/p", false),
            open_osc8("https://osc8.test/x", false),
            open_url("./notes.md", false),
            open_osc8("ngterm://session/00000000-0000-0000-0000-000000000007", false),
        ]
    );
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn mouse_capture_completes_reports_when_shift_changes_before_release(cx: &mut TestAppContext) {
    let script =
        "stty raw -echo; printf '\\033[?1000h\\033[?1006hready\\r\\nhttps://example.com/p'; exec cat > mouse-input";
    let mut f = fixture(cx, script, config(""));
    f.wait_painted("example.com/p");
    f.focus();
    let captured = f.dir.path().join("mouse-input");
    let mut expected = Vec::new();
    for (button, code) in [
        (MouseButton::Left, 0),
        (MouseButton::Middle, 1),
        (MouseButton::Right, 2),
    ] {
        f.cx.simulate_mouse_move(Fixture::at(2, 1), None, Modifiers::control());
        f.cx.simulate_mouse_down(Fixture::at(2, 1), button, Modifiers::control());
        f.cx.simulate_modifiers_change(CTRL_SHIFT);
        f.cx.simulate_mouse_up(Fixture::at(2, 1), button, CTRL_SHIFT);
        expected.extend_from_slice(format!("\x1b[<{};3;2M\x1b[<{};3;2m", code + 16, code + 20).as_bytes());
    }
    f.type_keys("x");
    expected.push(b'x');
    f.settle(|_| std::fs::read(&captured).is_ok_and(|bytes| bytes.ends_with(b"x")));
    assert_eq!(std::fs::read(captured).unwrap(), expected);
    assert!(opened_links(&f).is_empty());
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn mouse_capture_clears_a_cached_link_on_move_or_press(cx: &mut TestAppContext) {
    let script =
        "stty raw -echo; printf '\\033[?1000h\\033[?1006hready\\r\\nhttps://example.com/p'; exec cat > mouse-input";
    let mut f = fixture(cx, script, config(""));
    f.wait_painted("example.com/p");
    let captured = f.dir.path().join("mouse-input");
    for move_first in [true, false] {
        f.pane().set_mouse_reporting(false);
        f.cx.simulate_mouse_move(Fixture::at(2, 1), None, Modifiers::control());
        assert!(f.view.read_with(f.cx, |view, _| view.hovered_link().is_some()));
        f.pane().set_mouse_reporting(true);
        if move_first {
            f.cx.simulate_mouse_move(Fixture::at(2, 1), None, Modifiers::control());
            assert!(f.view.read_with(f.cx, |view, _| view.hovered_link().is_none()));
        }
        f.click(2, 1, Modifiers::control());
        f.cx.run_until_parked();
        assert!(opened_links(&f).is_empty());
    }
    f.type_keys("x");
    f.settle(|_| std::fs::read(&captured).is_ok_and(|bytes| bytes.ends_with(b"x")));
    assert_eq!(
        std::fs::read(captured).unwrap(),
        b"\x1b[<16;3;2M\x1b[<16;3;2m\x1b[<16;3;2M\x1b[<16;3;2mx"
    );
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn mouse_capture_does_not_report_a_release_for_a_shift_press(cx: &mut TestAppContext) {
    let script =
        "stty raw -echo; printf '\\033[?1000h\\033[?1006hready\\r\\nhttps://example.com/p'; exec cat > mouse-input";
    let mut f = fixture(cx, script, config(""));
    f.wait_painted("example.com/p");
    let captured = f.dir.path().join("mouse-input");
    f.cx.simulate_mouse_down(Fixture::at(2, 1), MouseButton::Left, CTRL_SHIFT);
    f.cx.simulate_mouse_up(Fixture::at(2, 1), MouseButton::Left, Modifiers::control());
    f.type_keys("x");
    f.settle(|_| std::fs::read(&captured).is_ok_and(|bytes| bytes.ends_with(b"x")));
    assert_eq!(std::fs::read(captured).unwrap(), b"x");
    assert!(opened_links(&f).is_empty());
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn mouse_capture_keeps_shift_when_the_config_sends_it_to_the_program(cx: &mut TestAppContext) {
    let script = "stty raw -echo; printf '\\033[?1000h\\033[?1006hready\\r\\n\\033]8;;ngterm://session/00000000-0000-0000-0000-000000000007\\033\\\\session\\033]8;;\\033\\\\'; exec cat > mouse-input";
    let mut f = fixture(cx, script, config("mouse-shift-capture = true\n"));
    f.wait_painted("session");
    f.focus();
    let captured = f.dir.path().join("mouse-input");
    f.cx.simulate_mouse_move(Fixture::at(2, 1), None, Modifiers::default());
    f.cx.simulate_modifiers_change(CTRL_SHIFT);
    assert!(f.view.read_with(f.cx, |view, _| view.hovered_link().is_none()));
    f.click(2, 1, CTRL_SHIFT);
    f.type_keys("x");
    f.settle(|_| std::fs::read(&captured).is_ok_and(|bytes| bytes.ends_with(b"x")));
    assert_eq!(std::fs::read(captured).unwrap(), b"\x1b[<20;3;2M\x1b[<20;3;2mx");
    assert!(opened_links(&f).is_empty());
}

/// Ghostty's `mouseShiftCapture`: the config's four values against a program that asks nothing, `CSI > 0 s` or
/// `CSI > 1 s`.
#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_shift_click_goes_where_the_config_and_the_programs_request_say(cx: &mut TestAppContext) {
    for (request, captures) in [
        (
            "",
            [("false", false), ("true", true), ("always", true), ("never", false)],
        ),
        (
            "\\033[>0s",
            [("false", false), ("true", false), ("always", true), ("never", false)],
        ),
        (
            "\\033[>1s",
            [("false", true), ("true", true), ("always", true), ("never", false)],
        ),
    ] {
        let script = format!(
            "stty raw -echo; printf '\\033[?1000h\\033[?1006h{request}ready\\r\\nhttps://example.com/p'; exec cat > mouse-input"
        );
        let mut f = fixture(cx, &script, config(""));
        f.wait_painted("example.com/p");
        let captured = f.dir.path().join("mouse-input");
        let mut expected = Vec::new();
        for (value, program) in captures {
            let case = format!("{value} with {request:?}");
            f.terminal.update(f.cx, |terminal, cx| {
                terminal.set_config(config(&format!("mouse-shift-capture = {value}\n")), cx);
            });
            f.events.borrow_mut().clear();
            f.click(
                2,
                1,
                Modifiers {
                    shift: true,
                    ..Modifiers::default()
                },
            );
            f.cx.simulate_mouse_move(Fixture::at(2, 1), None, CTRL_SHIFT);
            let lit = f.view.read_with(f.cx, |view, _| view.hovered_link().is_some());
            assert_eq!(lit, !program, "{case}: the link under Ctrl+Shift");
            f.click(2, 1, CTRL_SHIFT);
            f.cx.run_until_parked();
            if program {
                expected.extend_from_slice(b"\x1b[<4;3;2M\x1b[<4;3;2m\x1b[<20;3;2M\x1b[<20;3;2m");
                assert!(opened_links(&f).is_empty(), "{case}");
            } else {
                assert_eq!(opened_links(&f), [open_url("https://example.com/p", false)], "{case}");
            }
        }
        f.focus();
        f.type_keys("x");
        expected.push(b'x');
        f.settle(|_| std::fs::read(&captured).is_ok_and(|bytes| bytes.ends_with(b"x")));
        assert_eq!(
            std::fs::read(captured).unwrap().escape_ascii().to_string(),
            expected.escape_ascii().to_string(),
            "{request:?}"
        );
    }
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_program_that_asks_for_shift_gets_the_motion_of_a_shift_drag(cx: &mut TestAppContext) {
    let script =
        "stty raw -echo; printf '\\033[?1002h\\033[?1006h\\033[>1sready\\r\\nhello world'; exec cat > mouse-input";
    let mut f = fixture(cx, script, config(""));
    f.wait_painted("hello world");
    let captured = f.dir.path().join("mouse-input");
    let shift = Modifiers::shift();
    f.cx.simulate_mouse_down(Fixture::at(0, 1), MouseButton::Left, shift);
    f.cx.simulate_mouse_move(Fixture::at(4, 1), Some(MouseButton::Left), shift);
    f.cx.simulate_mouse_up(Fixture::at(4, 1), MouseButton::Left, shift);
    assert_eq!(f.selection(), None);
    f.type_keys("x");
    f.settle(|_| std::fs::read(&captured).is_ok_and(|bytes| bytes.ends_with(b"x")));
    assert_eq!(
        std::fs::read(captured).unwrap().escape_ascii().to_string(),
        b"\x1b[<4;1;2M\x1b[<36;5;2M\x1b[<4;5;2mx".escape_ascii().to_string()
    );
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_program_that_asks_for_shift_gets_a_shift_click_over_an_older_selection(cx: &mut TestAppContext) {
    let script =
        "stty raw -echo; printf '\\033[?1000h\\033[?1006h\\033[>1sready\\r\\nhello world'; exec cat > mouse-input";
    let mut f = fixture(cx, script, config(""));
    f.wait_painted("hello world");
    let captured = f.dir.path().join("mouse-input");
    f.pane().set_mouse_reporting(false);
    f.click(1, 1, Modifiers::default());
    f.click(1, 1, Modifiers::default());
    assert_eq!(f.selection().as_deref(), Some("hello"));
    f.pane().set_mouse_reporting(true);
    // past the repeat interval, where a Shift-click extends the selection
    std::thread::sleep(Duration::from_millis(600));
    f.click(8, 1, Modifiers::shift());
    assert_eq!(f.selection(), None);
    f.type_keys("x");
    f.settle(|_| std::fs::read(&captured).is_ok_and(|bytes| bytes.ends_with(b"x")));
    assert_eq!(
        std::fs::read(captured).unwrap().escape_ascii().to_string(),
        b"\x1b[<4;9;2M\x1b[<4;9;2mx".escape_ascii().to_string()
    );
}

/// A program over the line `hello world` that starts with `modes`. It writes `change` when the file `go` is there.
fn drag_script(modes: &str, change: &str) -> String {
    format!(
        "stty raw -echo; printf '{modes}ready\\r\\nhello world'; \
         (while [ ! -e go ]; do sleep 0.02; done; printf '{change}\\r\\nchanged') & exec cat > mouse-input"
    )
}

/// The left edge of the first cell of `hello world`, and the right edge of its cell `last`.
fn over_line(last: u16) -> (Point<Pixels>, Point<Pixels>) {
    let (from, to) = (Fixture::at(0, 1), Fixture::at(last, 1));
    (point(from.x - px(4.), from.y), point(to.x + px(3.), to.y))
}

const TRACKS: &str = "\\033[?1002h\\033[?1006h";
const STOPS: &str = "\\033[?1002l";
const ASKS: &str = "\\033[>1s";
const REFUSES: &str = "\\033[>0s";
const HELD: Option<MouseButton> = Some(MouseButton::Left);

/// The press decides who has the button until it goes up. In Ghostty each event decides.
#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_drag_that_began_as_a_selection_stays_one_until_the_button_goes_up(cx: &mut TestAppContext) {
    let (shift, plain) = (Modifiers::shift(), Modifiers::default());
    for (modes, change, before, after) in [
        (TRACKS, ASKS, shift, shift),
        (TRACKS, "", shift, plain),
        (TRACKS, STOPS, shift, plain),
        ("", TRACKS, plain, plain),
    ] {
        let case = format!("{modes:?}, then {change:?}, Shift {} at the end", after.shift);
        let mut f = fixture(cx, &drag_script(modes, change), config(""));
        f.wait_painted("hello world");
        let (from, to) = over_line(4);
        f.cx.simulate_mouse_down(from, MouseButton::Left, before);
        f.cx.simulate_mouse_move(to, HELD, before);
        assert_eq!(f.selection().as_deref(), Some("hello"), "{case}");
        f.change();
        let (_, end) = over_line(10);
        f.cx.simulate_mouse_move(end, HELD, after);
        assert_eq!(f.selection().as_deref(), Some("hello world"), "{case}");
        f.cx.simulate_mouse_up(end, MouseButton::Left, after);
        assert_eq!(
            f.selection().as_deref(),
            Some("hello world"),
            "{case}: the button is up"
        );
        run_queued(&f.terminal, f.cx);
        let primary = f.cx.update(|_, cx| {
            super::selection_clipboard::read(ngterm_term::ClipboardLocation::Selection, cx).and_then(|item| item.text())
        });
        assert_eq!(primary.as_deref(), Some("hello world"), "{case}");
        assert_eq!(f.mouse_input(), "", "{case}");
    }
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_drag_that_began_with_the_program_stays_with_it_until_the_button_goes_up(cx: &mut TestAppContext) {
    let (shift, plain) = (Modifiers::shift(), Modifiers::default());
    let asks = format!("{TRACKS}{ASKS}");
    for (modes, change, before, after, reports) in [
        (
            asks.as_str(),
            REFUSES,
            shift,
            shift,
            r"\x1b[<4;1;2M\x1b[<36;5;2M\x1b[<36;8;2M\x1b[<4;8;2m",
        ),
        (
            TRACKS,
            "",
            plain,
            shift,
            r"\x1b[<0;1;2M\x1b[<32;5;2M\x1b[<36;8;2M\x1b[<4;8;2m",
        ),
        (TRACKS, STOPS, plain, plain, r"\x1b[<0;1;2M\x1b[<32;5;2M"),
    ] {
        let case = format!("{modes:?}, then {change:?}, Shift {} at the end", after.shift);
        let mut f = fixture(cx, &drag_script(modes, change), config(""));
        f.wait_painted("hello world");
        let (from, to) = over_line(4);
        f.cx.simulate_mouse_down(from, MouseButton::Left, before);
        f.cx.simulate_mouse_move(to, HELD, before);
        f.change();
        f.cx.simulate_mouse_move(Fixture::at(7, 1), HELD, after);
        assert_eq!(f.selection(), None, "{case}");
        f.cx.simulate_mouse_up(Fixture::at(7, 1), MouseButton::Left, after);
        assert_eq!(f.selection(), None, "{case}: the button is up");
        assert_eq!(f.mouse_input(), reports, "{case}");
    }
}

/// Each button has its own owner, and the program gets the motion only for a button that it has.
#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn two_held_buttons_each_keep_their_owner(cx: &mut TestAppContext) {
    let (shift, plain) = (Modifiers::shift(), Modifiers::default());
    let (from, to) = over_line(4);
    let over = Fixture::at(7, 1);
    let ignore = "right-click-action = ignore\n";

    // the program has the right button, and Shift selects with the left one
    let mut f = fixture(cx, &drag_script(TRACKS, ""), config(ignore));
    f.wait_painted("hello world");
    f.cx.simulate_mouse_down(from, MouseButton::Right, plain);
    f.cx.simulate_mouse_down(from, MouseButton::Left, shift);
    f.cx.simulate_mouse_move(to, HELD, shift);
    assert_eq!(f.selection().as_deref(), Some("hello"));
    f.cx.simulate_mouse_up(to, MouseButton::Left, shift);
    f.cx.simulate_mouse_up(to, MouseButton::Right, shift);
    assert_eq!(f.selection().as_deref(), Some("hello"));
    assert_eq!(f.mouse_input(), r"\x1b[<2;1;2M\x1b[<38;5;2M\x1b[<6;5;2m");

    // a press that the program gets takes the selection of the left button away, as each such press does
    let mut f = fixture(cx, &drag_script(TRACKS, ""), config(ignore));
    f.wait_painted("hello world");
    f.cx.simulate_mouse_down(from, MouseButton::Left, shift);
    f.cx.simulate_mouse_move(to, HELD, shift);
    f.cx.simulate_mouse_down(to, MouseButton::Right, plain);
    f.cx.simulate_mouse_move(over, HELD, plain);
    f.cx.simulate_mouse_up(over, MouseButton::Right, plain);
    f.cx.simulate_mouse_move(to, HELD, plain);
    f.cx.simulate_mouse_up(to, MouseButton::Left, plain);
    assert_eq!(f.selection(), None);
    assert_eq!(f.mouse_input(), r"\x1b[<2;5;2M\x1b[<34;8;2M\x1b[<2;8;2m");
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn autoscroll_of_a_shift_drag_goes_on_until_the_button_goes_up_or_the_program_gets_a_press(cx: &mut TestAppContext) {
    const TICK: Duration = Duration::from_millis(15);
    let (shift, plain) = (Modifiers::shift(), Modifiers::default());
    let lines = |f: &Fixture<'_>| f.selection().unwrap_or_default().lines().count();
    let top = |f: &Fixture<'_>| f.pane().read_text(ngterm_term::TextRegion::Viewport);
    for end in [MouseButton::Left, MouseButton::Right] {
        let script = format!("seq 1 80; {}", drag_script(TRACKS, ASKS));
        let mut f = fixture(cx, &script, config(""));
        f.wait_painted("hello world");
        let outside = point(px(20.), px(-50.));
        f.cx.simulate_mouse_down(Fixture::at(1, 3), MouseButton::Left, shift);
        f.cx.simulate_mouse_move(outside, HELD, shift);
        f.change();
        f.cx.simulate_modifiers_change(plain);
        f.cx.simulate_mouse_move(point(px(30.), px(-50.)), HELD, plain);
        let taken = lines(&f);
        f.cx.executor().advance_clock(TICK);
        f.settle(|f| lines(f) > taken);
        if end == MouseButton::Left {
            f.cx.simulate_mouse_up(outside, end, plain);
        } else {
            f.cx.simulate_mouse_down(Fixture::at(1, 3), end, plain);
        }
        let stopped = top(&f);
        f.cx.executor().advance_clock(TICK * 5);
        f.cx.run_until_parked();
        assert_eq!(top(&f), stopped, "{end:?}");
    }
}

// the browser chord (upstream's ⌘⇧ link override, `GhosttySurfaceViewInputTests`)

fn intent_of(browser: bool) -> ClickIntent {
    if browser {
        ClickIntent::Browser
    } else {
        ClickIntent::Normal
    }
}

fn open_url(url: &str, browser: bool) -> TerminalEvent {
    TerminalEvent::OpenUrl {
        url: url.to_owned(),
        intent: intent_of(browser),
        kind: LinkKind::Url,
    }
}

fn open_osc8(url: &str, browser: bool) -> TerminalEvent {
    TerminalEvent::OpenUrl {
        url: url.to_owned(),
        intent: intent_of(browser),
        kind: LinkKind::Osc8,
    }
}

const CTRL_SHIFT: Modifiers = Modifiers {
    control: true,
    alt: false,
    shift: true,
    platform: false,
    function: false,
};

const SUPER_SHIFT: Modifiers = Modifiers {
    control: false,
    alt: false,
    shift: true,
    platform: true,
    function: false,
};

/// The fixture's terminal as a session pane's (`pane`) or a sessionless one, under link-open `mode`.
fn link_owner(f: &mut Fixture<'_>, pane: bool, mode: LinkOpenMode) {
    let shared = f.view.read_with(f.cx, |view, _| Rc::clone(view.shared()));
    shared.set_owner(pane.then(|| ngterm_core::keymap::SurfaceOwner::Pane {
        session: uuid::Uuid::from_u128(7),
        token: "pane-token".into(),
    }));
    f.cx.update(|_, cx| links::sync_link_open_mode(mode, cx));
}

/// The links the terminal asked to open, in order.
fn opened_links(f: &Fixture<'_>) -> Vec<TerminalEvent> {
    f.events
        .borrow()
        .iter()
        .filter(|event| matches!(event, TerminalEvent::OpenUrl { .. }))
        .cloned()
        .collect()
}

/// Upstream's `testCommandShiftClickOnADetectedURLOpensTheBrowserInOverlayMode` and
/// `testCommandShiftClickOnAnOSC8LinkOpensItsTargetInTheBrowser`, in every overlay mode, Ctrl or Super standing
/// for ⌘.
#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn the_chord_opens_a_detected_url_or_an_osc8_link_in_the_browser(cx: &mut TestAppContext) {
    let script = "printf 'ready\\r\\nsee \\033]8;;https://osc8.test/x\\033\\\\here\\033]8;;\\033\\\\ or https://example.com/p'; exec sleep 30";
    let mut f = fixture(cx, script, config(""));
    f.wait_painted("example.com/p");
    link_owner(&mut f, true, LinkOpenMode::Overlay);
    f.cx.simulate_mouse_move(Fixture::at(20, 1), None, Modifiers::control());
    f.click(20, 1, Modifiers::control());
    f.cx.run_until_parked();
    assert_eq!(
        opened_links(&f),
        [open_url("https://example.com/p", false)],
        "Ctrl follows the setting"
    );
    for (index, mode) in [
        LinkOpenMode::Overlay,
        LinkOpenMode::Overlay95,
        LinkOpenMode::Overlay75,
        LinkOpenMode::Overlay50,
    ]
    .into_iter()
    .enumerate()
    {
        link_owner(&mut f, true, mode);
        f.events.borrow_mut().clear();
        let chord = if index % 2 == 0 { CTRL_SHIFT } else { SUPER_SHIFT };
        f.cx.simulate_mouse_move(Fixture::at(20, 1), None, chord);
        let hovered = f
            .view
            .read_with(f.cx, |view, _| view.hovered_link().map(|link| link.url.clone()));
        assert_eq!(hovered.as_deref(), Some("https://example.com/p"), "{mode:?}");
        f.click(20, 1, chord);
        f.cx.simulate_mouse_move(Fixture::at(5, 1), None, chord);
        f.click(5, 1, chord);
        f.cx.run_until_parked();
        assert_eq!(
            opened_links(&f),
            [
                open_url("https://example.com/p", true),
                open_osc8("https://osc8.test/x", true)
            ],
            "{mode:?}"
        );
    }
}

/// In an overlay mode Shift alone still extends a selection; the chord's Shift does not (upstream: "where the override
/// applies, use Shift-click to extend a selection").
#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn shift_alone_extends_the_selection_in_an_overlay_mode_and_the_chord_does_not(cx: &mut TestAppContext) {
    let script = "printf 'ready\\r\\nhello world\\r\\n'; exec sleep 30";
    let mut f = fixture(cx, script, config(""));
    f.wait_painted("hello world");
    link_owner(&mut f, true, LinkOpenMode::Overlay);
    for (modifiers, extends) in [(Modifiers::shift(), true), (CTRL_SHIFT, false)] {
        std::thread::sleep(Duration::from_millis(600));
        f.click(1, 1, Modifiers::default());
        f.click(1, 1, Modifiers::default());
        assert_eq!(f.selection().as_deref(), Some("hello"));
        std::thread::sleep(Duration::from_millis(600));
        f.click(8, 1, modifiers);
        assert_eq!(
            f.selection().as_deref() == Some("hello world"),
            extends,
            "{modifiers:?}"
        );
    }
}

/// Upstream's `testShiftPressedUnderAStillPointerKeepsTheLinkHovered`.
#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn shift_pressed_under_a_still_pointer_keeps_the_link_hovered(cx: &mut TestAppContext) {
    let script = "printf 'ready\\r\\nsee https://example.com/p'; exec sleep 30";
    let mut f = fixture(cx, script, config(""));
    f.wait_painted("example.com/p");
    f.focus();
    link_owner(&mut f, true, LinkOpenMode::Overlay);
    f.cx.simulate_mouse_move(Fixture::at(8, 1), None, Modifiers::control());
    assert!(f.view.read_with(f.cx, |view, _| view.hovered_link().is_some()));
    f.cx.simulate_modifiers_change(CTRL_SHIFT);
    assert!(
        f.view.read_with(f.cx, |view, _| view.hovered_link().is_some()),
        "the chord keeps it lit"
    );
    // in browser mode the chord is no link modifier: Shift puts the link out
    link_owner(&mut f, true, LinkOpenMode::Browser);
    f.cx.simulate_modifiers_change(Modifiers::control());
    f.cx.simulate_modifiers_change(CTRL_SHIFT);
    assert!(f.view.read_with(f.cx, |view, _| view.hovered_link().is_none()));
}

/// Upstream's `testCommandShiftClickOnAStillPointerWithoutAModifierChangeOpensTheBrowser`.
#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn the_chord_on_a_still_pointer_without_a_modifier_change_opens_the_browser(cx: &mut TestAppContext) {
    let script = "printf 'ready\\r\\nsee https://example.com/p'; exec sleep 30";
    let mut f = fixture(cx, script, config(""));
    f.wait_painted("example.com/p");
    link_owner(&mut f, true, LinkOpenMode::Overlay);
    f.cx.simulate_mouse_move(Fixture::at(8, 1), None, Modifiers::default());
    f.click(8, 1, CTRL_SHIFT);
    f.cx.run_until_parked();
    assert_eq!(opened_links(&f), [open_url("https://example.com/p", true)]);
}

/// Upstream's `testCommandShiftClickUnderMouseCaptureFollowsTheOverlaySetting`.
#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn the_chord_under_mouse_capture_follows_the_overlay_setting(cx: &mut TestAppContext) {
    let script = "stty -echo -icanon; printf '\\033[?1000hready\\r\\nsee https://example.com/p\\r\\n'; exec cat -v";
    let mut f = fixture(cx, script, config(""));
    f.wait_painted("example.com/p");
    link_owner(&mut f, true, LinkOpenMode::Overlay);
    f.cx.simulate_mouse_move(Fixture::at(8, 1), None, CTRL_SHIFT);
    f.click(8, 1, CTRL_SHIFT);
    f.cx.run_until_parked();
    assert_eq!(opened_links(&f), [open_url("https://example.com/p", false)]);
}

/// Upstream's `testCommandShiftClickInBrowserModeIsNotALinkClick`, and a terminal with no owning session (a HUD's,
/// the quick terminal's) takes no chord in an overlay mode either.
#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn the_chord_in_browser_mode_or_without_a_session_is_not_a_link_click(cx: &mut TestAppContext) {
    let script = "printf 'ready\\r\\nsee https://example.com/p'; exec sleep 30";
    let mut f = fixture(cx, script, config(""));
    f.wait_painted("example.com/p");
    for (pane, mode) in [(true, LinkOpenMode::Browser), (false, LinkOpenMode::Overlay)] {
        link_owner(&mut f, pane, mode);
        f.cx.simulate_mouse_move(Fixture::at(8, 1), None, CTRL_SHIFT);
        assert!(f.view.read_with(f.cx, |view, _| view.hovered_link().is_none()));
        f.click(8, 1, CTRL_SHIFT);
        f.cx.run_until_parked();
        assert!(opened_links(&f).is_empty(), "{pane} {mode:?}");
    }
}

const CTRL_ALT: Modifiers = Modifiers {
    control: true,
    alt: true,
    shift: false,
    platform: false,
    function: false,
};

/// Upstream's `testCommandOptionClickOnALinkRevealsIt`, Ctrl standing for ⌘ and Alt for ⌥: the reveal chord lights
/// the link as Ctrl alone does (its Alt stripped) and the click asks for a reveal, in every mode and from a terminal
/// with no owning session too.
#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn the_reveal_chord_lights_the_link_and_asks_for_a_reveal(cx: &mut TestAppContext) {
    let script = "printf 'ready\\r\\nsee /tmp/main.go:42 or https://example.com/p'; exec sleep 30";
    let mut f = fixture(cx, script, config(""));
    f.wait_painted("example.com/p");
    for (pane, mode) in [
        (true, LinkOpenMode::Overlay),
        (true, LinkOpenMode::Browser),
        (false, LinkOpenMode::Overlay),
    ] {
        link_owner(&mut f, pane, mode);
        f.events.borrow_mut().clear();
        f.cx.simulate_mouse_move(Fixture::at(8, 1), None, CTRL_ALT);
        let hovered = f
            .view
            .read_with(f.cx, |view, _| view.hovered_link().map(|link| link.url.clone()));
        assert_eq!(hovered.as_deref(), Some("/tmp/main.go:42"), "{pane} {mode:?}");
        f.click(8, 1, CTRL_ALT);
        f.cx.run_until_parked();
        assert_eq!(
            opened_links(&f),
            [TerminalEvent::OpenUrl {
                url: "/tmp/main.go:42".to_owned(),
                intent: ClickIntent::Reveal,
                kind: LinkKind::Url,
            }],
            "{pane} {mode:?}"
        );
    }
}

/// Upstream's `testCommandOptionDragKeepsTheRectangleSelection`: a dragged reveal chord reveals nothing and keeps the
/// block selection Ctrl+Alt draws.
#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_dragged_reveal_chord_keeps_the_block_selection_and_opens_nothing(cx: &mut TestAppContext) {
    let script = "printf 'ready\\r\\n/tmp/main.go:42 abc\\r\\n/tmp/other.go:7 def'; exec sleep 30";
    let mut f = fixture(cx, script, config(""));
    f.wait_painted("other.go:7");
    link_owner(&mut f, true, LinkOpenMode::Overlay);
    f.cx.simulate_mouse_move(Fixture::at(1, 1), None, CTRL_ALT);
    f.cx.simulate_mouse_down(Fixture::at(1, 1), MouseButton::Left, CTRL_ALT);
    f.cx.simulate_mouse_move(Fixture::at(4, 2), Some(MouseButton::Left), CTRL_ALT);
    f.cx.simulate_mouse_up(Fixture::at(4, 2), MouseButton::Left, CTRL_ALT);
    f.cx.run_until_parked();
    assert!(opened_links(&f).is_empty());
    assert_eq!(f.selection().as_deref(), Some("tmp\ntmp"), "a block, not a stream");
}

/// The keys of a block selection: Option on macOS, Ctrl+Alt elsewhere.
const BLOCK: Modifiers = Modifiers {
    control: !cfg!(target_os = "macos"),
    ..CTRL_ALT
};

fn pointer(f: &Fixture<'_>) -> CursorStyle {
    f.view.read_with(f.cx, |view, _| view.pointer_style())
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn the_pointer_shows_what_a_drag_with_the_held_keys_does(cx: &mut TestAppContext) {
    const PROGRAM: CursorStyle = CursorStyle::Arrow;
    for (mode, block) in [("", CursorStyle::Crosshair), ("\\033[?1000h", PROGRAM)] {
        let script = format!("printf '\\033]22;progress\\033\\\\{mode}ready'; exec sleep 30");
        let mut f = fixture(cx, &script, config(""));
        f.settle(|f| pointer(f) == PROGRAM);
        f.focus();
        // the mouse mode alone counts, not whether the pane lets the program have the mouse
        f.pane().set_mouse_reporting(false);
        let redraws = Rc::new(std::cell::Cell::new(0));
        let view = f.view.clone();
        f.cx.update(|_, cx| {
            let redraws = Rc::clone(&redraws);
            cx.observe(&view, move |_, _| redraws.set(redraws.get() + 1)).detach();
        });
        f.cx.simulate_mouse_move(Fixture::at(1, 3), None, Modifiers::default());
        for (held, expected) in [
            (BLOCK, block),
            (BLOCK | Modifiers::shift(), CursorStyle::Crosshair),
            (Modifiers::shift(), CursorStyle::IBeam),
            (Modifiers::default(), PROGRAM),
        ] {
            let (shown, before) = (pointer(&f), redraws.get());
            f.cx.simulate_modifiers_change(held);
            assert_eq!(pointer(&f), expected, "{mode:?} {held:?}");
            assert_eq!(redraws.get() > before, shown != expected, "{mode:?} {held:?}: drawn");
        }

        f.cx.simulate_modifiers_change(Modifiers::shift());
        assert_eq!(pointer(&f), CursorStyle::IBeam);
        f.cx.simulate_mouse_move(Fixture::at(2, 3), None, Modifiers::default());
        assert_eq!(pointer(&f), PROGRAM, "{mode:?}: the keys went up in another window");
        let at = Fixture::at(2, 3);
        f.cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::shift());
        assert_eq!(pointer(&f), CursorStyle::IBeam, "{mode:?}: a press tells of the keys");
        f.cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::default());
        assert_eq!(pointer(&f), PROGRAM, "{mode:?}: a release tells of the keys");
    }
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_window_that_loses_the_keyboard_drops_the_shape_of_the_keys(cx: &mut TestAppContext) {
    let script = "printf '\\033]22;progress\\033\\\\ready'; exec sleep 30";
    let mut f = fixture(cx, script, config(""));
    f.settle(|f| pointer(f) == CursorStyle::Arrow);
    f.cx.update(|window, _| window.activate_window());
    f.focus();
    f.cx.simulate_modifiers_change(BLOCK);
    assert_eq!(pointer(&f), CursorStyle::Crosshair);
    f.cx.deactivate_window();
    assert_eq!(pointer(&f), CursorStyle::Arrow);

    f.cx.update(|window, _| window.activate_window());
    f.cx.run_until_parked();
    let at = Fixture::at(2, 3);
    f.cx.simulate_mouse_down(at, MouseButton::Left, BLOCK);
    f.cx.deactivate_window();
    assert_eq!(pointer(&f), CursorStyle::Crosshair, "a drag still selects a block");
    f.cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::default());
    assert_eq!(pointer(&f), CursorStyle::Arrow);
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_live_link_keeps_the_hand_under_the_keys_of_a_selection(cx: &mut TestAppContext) {
    for (mode, held, beside) in [
        ("", CTRL_ALT, CursorStyle::Crosshair),
        ("\\033[?1000h", CTRL_SHIFT, CursorStyle::IBeam),
    ] {
        let script =
            format!("printf '\\033]22;progress\\033\\\\{mode}ready\\r\\nsee https://example.com/p'; exec sleep 30");
        let mut f = fixture(cx, &script, config(""));
        f.wait_painted("example.com/p");
        f.focus();
        f.cx.simulate_mouse_move(Fixture::at(8, 1), None, Modifiers::default());
        f.cx.simulate_modifiers_change(held);
        assert_eq!(pointer(&f), CursorStyle::PointingHand, "{mode:?}");
        f.cx.simulate_mouse_move(Fixture::at(1, 3), None, held);
        assert_eq!(pointer(&f), beside, "{mode:?}");
        f.cx.simulate_modifiers_change(Modifiers::default());
        assert_eq!(pointer(&f), CursorStyle::Arrow, "{mode:?}");
    }
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn alt_alone_drags_a_block_on_macos_only(cx: &mut TestAppContext) {
    let mut f = fixture(cx, "printf 'ready\\r\\nabcdef\\r\\nghijkl'; exec sleep 30", config(""));
    f.wait_painted("ghijkl");
    let alt = Modifiers::alt();
    f.cx.simulate_mouse_down(Fixture::at(1, 1), MouseButton::Left, alt);
    f.cx.simulate_mouse_move(Fixture::at(4, 2), Some(MouseButton::Left), alt);
    f.cx.simulate_mouse_up(Fixture::at(4, 2), MouseButton::Left, alt);
    let expected = if cfg!(target_os = "macos") {
        "bcd\nhij"
    } else {
        "bcdef\nghij"
    };
    assert_eq!(f.selection().as_deref(), Some(expected));
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn right_click_follows_right_click_action(cx: &mut TestAppContext) {
    let script = "stty -echo -icanon; printf 'ready\\r\\nhello world\\r\\n'; exec cat";
    // paste (ngterm's default setting writes it): the selection goes, the clipboard is pasted
    let mut f = fixture(cx, script, config("right-click-action = paste\n"));
    f.wait_painted("hello world");
    f.cx.write_to_clipboard(ClipboardItem::new_string("from-clipboard".into()));
    f.click(1, 1, Modifiers::default());
    f.click(1, 1, Modifiers::default());
    assert_eq!(f.selection().as_deref(), Some("hello"));
    f.cx.simulate_mouse_down(Fixture::at(1, 1), MouseButton::Right, Modifiers::default());
    f.cx.simulate_mouse_up(Fixture::at(1, 1), MouseButton::Right, Modifiers::default());
    f.wait_painted("from-clipboard");
    assert_eq!(f.selection(), None);
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn right_click_copy_and_ignore(cx: &mut TestAppContext) {
    let script = "printf 'ready\\r\\nhello world\\r\\n'; exec sleep 30";
    let mut f = fixture(cx, script, config("right-click-action = copy\n"));
    f.wait_painted("hello world");
    f.click(7, 1, Modifiers::default());
    f.click(7, 1, Modifiers::default());
    f.cx.simulate_mouse_down(Fixture::at(1, 1), MouseButton::Right, Modifiers::default());
    f.cx.simulate_mouse_up(Fixture::at(1, 1), MouseButton::Right, Modifiers::default());
    run_queued(&f.terminal, f.cx);
    let copied = f.cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(copied.as_deref(), Some("world"));
    assert_eq!(f.selection(), None, "copied and dropped");
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn right_click_ignore_and_context_menu(cx: &mut TestAppContext) {
    let script = "printf 'ready\\r\\nhello world\\r\\n'; exec sleep 30";
    let mut f = fixture(cx, script, config("right-click-action = ignore\n"));
    f.wait_painted("hello world");
    f.cx.update(|_, cx| {
        super::selection_clipboard::write(
            ngterm_term::ClipboardLocation::Selection,
            ClipboardItem::new_string("untouched".into()),
            cx,
        );
    });
    f.cx.simulate_mouse_down(Fixture::at(1, 1), MouseButton::Right, Modifiers::default());
    f.cx.simulate_mouse_up(Fixture::at(1, 1), MouseButton::Right, Modifiers::default());
    assert_eq!(f.selection(), None);
    // context-menu (Ghostty's default): the word, copied per copy-on-select (the primary selection by default)
    f.terminal.update(f.cx, |terminal, cx| {
        terminal.set_config(config("right-click-action = context-menu\n"), cx);
    });
    f.cx.simulate_mouse_down(Fixture::at(8, 1), MouseButton::Right, Modifiers::default());
    f.cx.simulate_mouse_up(Fixture::at(8, 1), MouseButton::Right, Modifiers::default());
    run_queued(&f.terminal, f.cx);
    assert_eq!(f.selection().as_deref(), Some("world"));
    let primary = f.cx.update(|_, cx| {
        super::selection_clipboard::read(ngterm_term::ClipboardLocation::Selection, cx).and_then(|item| item.text())
    });
    assert_eq!(primary.as_deref(), Some("world"));
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn middle_click_follows_its_action_not_copy_on_select(cx: &mut TestAppContext) {
    let script = "stty -echo -icanon; printf 'ready\\r\\n'; exec cat";
    let mut f = fixture(cx, script, config("middle-click-action = ignore\n"));
    f.cx.update(|_, cx| {
        super::selection_clipboard::write(
            ngterm_term::ClipboardLocation::Selection,
            ClipboardItem::new_string("primary-text".into()),
            cx,
        );
    });
    f.cx.write_to_clipboard(ClipboardItem::new_string("clipboard-text".into()));
    let middle = |f: &mut Fixture<'_>| {
        f.cx.simulate_mouse_down(Fixture::at(1, 1), MouseButton::Middle, Modifiers::default());
        f.cx.simulate_mouse_up(Fixture::at(1, 1), MouseButton::Middle, Modifiers::default());
    };
    middle(&mut f);
    // clipboard-paste reads the clipboard
    f.terminal.update(f.cx, |terminal, cx| {
        terminal.set_config(config("middle-click-action = clipboard-paste\n"), cx);
    });
    middle(&mut f);
    f.wait_painted("clipboard-text");
    // primary-paste reads the primary selection, whatever copy-on-select is (Ghostty at LIBGHOSTTY_VT_REV)
    f.terminal.update(f.cx, |terminal, cx| {
        terminal.set_config(config("copy-on-select = clipboard\n"), cx);
    });
    middle(&mut f);
    f.wait_painted("clipboard-textprimary-text");
    // the first click, under `ignore`, pasted nothing
    let painted = f.painted();
    assert_eq!(
        painted.lines().nth(1).map(str::trim_end),
        Some("clipboard-textprimary-text"),
        "{painted}"
    );
}

/// The deck tells a hidden terminal of a release, which ends the press and does nothing that the user cannot see.
#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_release_on_a_hidden_terminal_copies_and_pastes_nothing(cx: &mut TestAppContext) {
    let script = "stty -echo -icanon; printf 'ready\\r\\nhello world\\r\\n'; exec cat";
    let mut f = fixture(cx, script, config("right-click-action = context-menu\n"));
    f.wait_painted("hello world");
    let set_primary = |f: &mut Fixture<'_>| {
        f.cx.update(|_, cx| {
            super::selection_clipboard::write(
                ngterm_term::ClipboardLocation::Selection,
                ClipboardItem::new_string("primary".into()),
                cx,
            );
        });
    };
    set_primary(&mut f);
    f.click(1, 1, Modifiers::default());
    for (button, column, selection) in [
        (MouseButton::Left, 1, "hello"),
        (MouseButton::Middle, 1, "hello"),
        (MouseButton::Right, 8, "world"),
    ] {
        let position = Fixture::at(column, 1);
        f.cx.simulate_mouse_down(position, button, Modifiers::default());
        run_queued(&f.terminal, f.cx);
        set_primary(&mut f);
        let up = gpui_kit::MouseUpEvent {
            button,
            position,
            ..gpui_kit::MouseUpEvent::default()
        };
        f.view.update(f.cx, |view, cx| {
            view.set_shown(false, cx);
            view.mouse_up(&up, cx);
            view.set_shown(true, cx);
        });
        run_queued(&f.terminal, f.cx);
        let primary = f.cx.update(|_, cx| {
            super::selection_clipboard::read(ngterm_term::ClipboardLocation::Selection, cx).and_then(|item| item.text())
        });
        assert_eq!(primary.as_deref(), Some("primary"), "{button:?}");
        f.cx.simulate_mouse_move(Fixture::at(10, 1), None, Modifiers::default());
        assert_eq!(f.selection().as_deref(), Some(selection), "{button:?}: the press ended");
    }
    f.wait_painted("primary");
    f.pane().write(b"end\n").unwrap();
    f.wait_painted("end");
    assert_eq!(
        f.painted().matches("primary").count(),
        1,
        "only the middle press pasted"
    );
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn copy_on_select_false_leaves_the_primary_selection_alone(cx: &mut TestAppContext) {
    let script = "printf 'ready\\r\\nhello world\\r\\n'; exec sleep 30";
    let mut f = fixture(cx, script, config("copy-on-select = false\n"));
    f.wait_painted("hello world");
    f.cx.update(|_, cx| {
        super::selection_clipboard::write(
            ngterm_term::ClipboardLocation::Selection,
            ClipboardItem::new_string("untouched".into()),
            cx,
        );
    });
    f.click(1, 1, Modifiers::default());
    f.click(1, 1, Modifiers::default());
    f.cx.run_until_parked();
    assert_eq!(f.selection().as_deref(), Some("hello"));
    let primary = f.cx.update(|_, cx| {
        super::selection_clipboard::read(ngterm_term::ClipboardLocation::Selection, cx).and_then(|item| item.text())
    });
    assert_eq!(primary.as_deref(), Some("untouched"));
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_mouse_selection_leaves_the_system_clipboard_alone_unless_copy_on_select_says_clipboard(cx: &mut TestAppContext) {
    // the defaults copy a selection to the selection clipboard only (upstream #792)
    let script = "printf 'ready\\r\\nhello world\\r\\n'; exec sleep 30";
    let mut f = fixture(cx, script, config(""));
    f.wait_painted("hello world");
    f.cx.write_to_clipboard(ClipboardItem::new_string("seeded".into()));
    let clipboard = |f: &mut Fixture<'_>| f.cx.read_from_clipboard().and_then(|item| item.text());
    let primary = |f: &mut Fixture<'_>| {
        f.cx.update(|_, cx| {
            super::selection_clipboard::read(ngterm_term::ClipboardLocation::Selection, cx).and_then(|item| item.text())
        })
    };
    f.click(1, 1, Modifiers::default());
    f.click(1, 1, Modifiers::default());
    run_queued(&f.terminal, f.cx);
    assert_eq!(f.selection().as_deref(), Some("hello"));
    assert_eq!(primary(&mut f).as_deref(), Some("hello"));
    assert_eq!(clipboard(&mut f).as_deref(), Some("seeded"));
    // `copy-on-select = clipboard` puts a selection on the system clipboard only (Ghostty's meaning at the pin; the
    // older libghostty upstream links copied to both, docs/development.md > The selection clipboard)
    f.terminal.update(f.cx, |terminal, cx| {
        terminal.set_config(config("copy-on-select = clipboard\n"), cx);
    });
    std::thread::sleep(Duration::from_millis(600));
    f.click(8, 1, Modifiers::default());
    f.click(8, 1, Modifiers::default());
    run_queued(&f.terminal, f.cx);
    assert_eq!(f.selection().as_deref(), Some("world"));
    assert_eq!(clipboard(&mut f).as_deref(), Some("world"));
    assert_eq!(primary(&mut f).as_deref(), Some("hello"));
    // `copy-on-select = both` puts every selection on the system clipboard as well
    f.terminal.update(f.cx, |terminal, cx| {
        terminal.set_config(config("copy-on-select = both\n"), cx);
    });
    std::thread::sleep(Duration::from_millis(600));
    f.click(1, 0, Modifiers::default());
    f.click(1, 0, Modifiers::default());
    run_queued(&f.terminal, f.cx);
    assert_eq!(f.selection().as_deref(), Some("ready"));
    assert_eq!(clipboard(&mut f).as_deref(), Some("ready"));
    assert_eq!(primary(&mut f).as_deref(), Some("ready"));
}

const STANDARD: ngterm_term::ClipboardLocation = ngterm_term::ClipboardLocation::Standard;
const SELECTION: ngterm_term::ClipboardLocation = ngterm_term::ClipboardLocation::Selection;

/// The text and the HTML that `location` offers another program.
fn offered(f: &mut Fixture<'_>, location: ngterm_term::ClipboardLocation) -> (Option<String>, Option<String>) {
    let mut part = |mime: &str| {
        let read =
            f.cx.update(|_, cx| super::selection_clipboard::read_mimes(location, &[mime.to_owned()], cx).unwrap());
        read.into_iter()
            .next()
            .map(|part| String::from_utf8(part.data).unwrap())
    };
    (part("text/plain"), part("text/html"))
}

/// Puts text with HTML on both clipboards, for a copy to replace.
fn seed_clipboards(f: &mut Fixture<'_>) {
    f.cx.update(|_, cx| {
        for location in [STANDARD, SELECTION] {
            super::selection_clipboard::write_html(location, Some("seeded".into()), "<i>seeded</i>".into(), cx);
        }
    });
}

fn is_seeded(offered: &(Option<String>, Option<String>)) -> bool {
    offered.0.as_deref() == Some("seeded") && offered.1.as_deref() == Some("<i>seeded</i>")
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn copy_on_select_gives_each_location_the_text_and_its_html(cx: &mut TestAppContext) {
    let colors = "palette = 1=#abcdef\nbackground = #123456\nforeground = #fedcba\n\
                  clipboard-codepoint-map = U+2500=U+002D\n";
    let script = "printf 'ready\\r\\n\\033[31mhel\u{2500}lo\\033[0m world\\r\\n'; exec sleep 30";
    let mut f = fixture(cx, script, config(colors));
    f.wait_painted("world");
    let html = "<div style=\"font-family: monospace; white-space: pre;\">\
                <div style=\"display: inline;color: rgb(171, 205, 239);\">hel-lo</div></div>";
    for (value, locations) in [
        ("primary", &[SELECTION][..]),
        ("clipboard", &[STANDARD]),
        ("both", &[STANDARD, SELECTION]),
        ("false", &[]),
    ] {
        f.terminal.update(f.cx, |terminal, cx| {
            terminal.set_config(config(&format!("{colors}copy-on-select = {value}\n")), cx);
        });
        seed_clipboards(&mut f);
        std::thread::sleep(Duration::from_millis(600));
        f.click(1, 1, Modifiers::default());
        f.click(1, 1, Modifiers::default());
        run_queued(&f.terminal, f.cx);
        assert_eq!(f.selection().as_deref(), Some("hel\u{2500}lo"), "{value}");
        for location in [STANDARD, SELECTION] {
            let offered = offered(&mut f, location);
            if locations.contains(&location) {
                assert_eq!(
                    offered,
                    (Some("hel-lo".into()), Some(html.into())),
                    "{value}: {location:?}"
                );
            } else {
                assert!(is_seeded(&offered), "{value}: {location:?}: {offered:?}");
            }
        }
    }
}

/// Selects `hello` in the second row, with the seeded text on both clipboards.
fn select_hello(f: &mut Fixture<'_>) {
    f.pane()
        .select(GridPoint::viewport(0, 1), GridPoint::viewport(4, 1), false)
        .unwrap();
    assert_eq!(f.selection().as_deref(), Some("hello"));
    seed_clipboards(f);
}

/// A program that copies `program` at Enter. The pane reads nothing after the copy until the app answered it, so the
/// text that shows it comes first.
const COPIES_ON_ENTER: &str = "stty -echo; printf 'ready\\r\\nhello\\r\\n'; read _; \
                               printf 'written\\033]52;c;cHJvZ3JhbQ==\\007'; read _; printf answered; exec sleep 30";

/// The text on `location` that the next input finds after `input`: no task of the app runs between them.
fn text_after(
    f: &mut Fixture<'_>,
    location: ngterm_term::ClipboardLocation,
    input: impl FnOnce(&mut gpui_kit::Window, &mut gpui_kit::App),
) -> Option<String> {
    f.cx.update(input);
    f.cx.update(|_, cx| super::selection_clipboard::read(location, cx).and_then(|item| item.text()))
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn the_next_input_finds_each_copy_on_the_clipboard(cx: &mut TestAppContext) {
    let script = "printf 'ready\\r\\nhello world\\r\\n'; exec sleep 30";
    let mut f = fixture(
        cx,
        script,
        config("copy-on-select = both\nright-click-action = copy\nclick-repeat-interval = 1\n"),
    );
    f.wait_painted("hello world");
    f.focus();
    select_hello(&mut f);
    let copied = text_after(&mut f, STANDARD, |window, cx| {
        window.dispatch_keystroke(keystroke("ctrl-shift-c"), cx);
    });
    assert_eq!(copied.as_deref(), Some("hello"), "copy_to_clipboard");

    let row = Fixture::at(0, 1).y;
    let (start, end) = (point(px(2. + 6. * 10. + 1.), row), point(px(2. + 10. * 10. + 8.), row));
    for location in [STANDARD, SELECTION] {
        seed_clipboards(&mut f);
        f.cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
        f.cx.simulate_mouse_move(end, Some(MouseButton::Left), Modifiers::default());
        let copied = text_after(&mut f, location, |window, cx| {
            let release = gpui_kit::MouseUpEvent {
                button: MouseButton::Left,
                position: end,
                modifiers: Modifiers::default(),
                click_count: 1,
            };
            window.dispatch_event(gpui_kit::PlatformInput::MouseUp(release), cx);
        });
        assert_eq!(copied.as_deref(), Some("world"), "copy-on-select: {location:?}");
    }

    select_hello(&mut f);
    let copied = text_after(&mut f, STANDARD, |window, cx| {
        let press = MouseDownEvent {
            button: MouseButton::Right,
            position: Fixture::at(1, 1),
            modifiers: Modifiers::default(),
            click_count: 1,
            first_mouse: false,
        };
        window.dispatch_event(gpui_kit::PlatformInput::MouseDown(press), cx);
    });
    assert_eq!(copied.as_deref(), Some("hello"), "right-click-action");
}

/// Two panes side by side, each with its script.
struct Panes<'a> {
    left: Entity<TerminalView>,
    right: Entity<TerminalView>,
    cx: &'a mut VisualTestContext,
    _dir: tempfile::TempDir,
}

/// The panes show `left` and `right` in the first row.
fn panes<'a>(cx: &'a mut TestAppContext, left: &str, right: &str, options: &str) -> Panes<'a> {
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().unwrap();
    let first = new_terminal(cx, "left", left, dir.path(), config(options));
    let second = new_terminal(cx, "right", right, dir.path(), config(options));
    let (pair, cx) = cx.add_window_view(|_, cx| Pair {
        left: cx.new(|cx| TerminalView::new(&first, ViewRole::Owner, cx)),
        right: cx.new(|cx| TerminalView::new(&second, ViewRole::Owner, cx)),
    });
    cx.simulate_scale_factor_change(1.0);
    cx.simulate_resize(size(px(640.), px(480.)));
    let (left, right) = pair.read_with(cx, |pair, _| (pair.left.clone(), pair.right.clone()));
    wait_view(&left, "left", cx);
    wait_view(&right, "right", cx);
    Panes {
        left,
        right,
        cx,
        _dir: dir,
    }
}

impl Panes<'_> {
    fn pane(&mut self, view: &Entity<TerminalView>) -> Rc<Pane> {
        view.read_with(self.cx, |view, _| view.shared().pane().unwrap())
    }

    /// Selects the first `columns` cells of `view`.
    fn select(&mut self, view: &Entity<TerminalView>, columns: u16) {
        let end = GridPoint::viewport(columns - 1, 0);
        self.pane(view).select(GridPoint::viewport(0, 0), end, false).unwrap();
    }

    fn seed(&mut self, text: &str) {
        let item = ClipboardItem::new_string(text.into());
        self.cx
            .update(|_, cx| super::selection_clipboard::write(STANDARD, item, cx));
    }

    /// Presses `chord` in `view`. No task of the app runs before the next input.
    fn press(&mut self, view: &Entity<TerminalView>, chord: &str) {
        self.cx.update(|window, cx| {
            window.focus(&view.read(cx).focus.clone(), cx);
            window.dispatch_keystroke(keystroke(chord), cx);
        });
    }

    /// Selects all text of `view` as a command does, without an input.
    fn select_all(&mut self, view: &Entity<TerminalView>) {
        let shared = view.read_with(self.cx, |view, _| Rc::clone(view.shared()));
        assert!(super::TerminalSurface::new(shared).binding_action("select_all"));
    }

    fn clipboard(&mut self) -> Option<String> {
        self.cx.read_from_clipboard().and_then(|item| item.text())
    }
}

const SHOWS_LEFT: &str = "stty -echo -icanon; printf 'left\\r\\n'; exec cat";
const SHOWS_RIGHT: &str = "stty -echo -icanon; printf 'right\\r\\n'; exec cat";

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn the_next_input_finds_a_copy_from_a_pane_without_the_keyboard(cx: &mut TestAppContext) {
    let mut f = panes(cx, SHOWS_LEFT, SHOWS_RIGHT, "keybind = all:ctrl+y=copy_to_clipboard\n");
    let (left, right) = (f.left.clone(), f.right.clone());
    f.select(&left, 4);
    f.seed("seeded");
    f.press(&right, "ctrl-y");
    assert_eq!(f.clipboard().as_deref(), Some("left"));
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_copy_by_a_key_goes_after_all_older_copies_and_pastes(cx: &mut TestAppContext) {
    let mut f = panes(cx, SHOWS_LEFT, SHOWS_RIGHT, "copy-on-select = clipboard\n");
    let (left, right) = (f.left.clone(), f.right.clone());
    for (user, text, other, old, pasted) in [
        (&left, "left", &right, "first", "firstright"),
        (&right, "right", &left, "second", "secondleft"),
    ] {
        f.select(user, u16::try_from(text.len()).unwrap());
        f.seed(old);
        f.press(user, "ctrl-shift-v");
        f.select_all(other);
        f.press(user, "ctrl-shift-v");
        f.press(user, "ctrl-shift-c");
        assert_eq!(f.clipboard().as_deref(), Some(text));
        wait_view(user, pasted, f.cx);
        assert_eq!(f.clipboard().as_deref(), Some(text));
    }
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_copy_replaces_the_text_that_a_program_in_another_pane_wrote_before_it(cx: &mut TestAppContext) {
    let program = COPIES_ON_ENTER.replace("ready", "left");
    let mut f = panes(cx, &program, SHOWS_RIGHT, "clipboard-write = allow\n");
    let (left, right) = (f.left.clone(), f.right.clone());
    f.select(&right, 5);
    f.seed("seeded");
    let pane = f.pane(&left);
    pane.write(b"\r").unwrap();
    wait_frame(&pane, "written");
    f.press(&right, "ctrl-shift-c");
    assert_eq!(f.clipboard().as_deref(), Some("right"));
    wait_view(&left, "written", f.cx);
    assert_eq!(f.clipboard().as_deref(), Some("right"));
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_program_that_wants_the_clipboard_asks_after_the_keys_that_follow_a_copy_by_the_user(cx: &mut TestAppContext) {
    let kitty = COPIES_ON_ENTER.replace(
        "\\033]52;c;cHJvZ3JhbQ==\\007",
        "\\033]5522;type=write\\033\\\\\\033]5522;type=wdata:mime=dGV4dC9wbGFpbg==;cHJvZ3JhbQ==\\033\\\\\
         \\033]5522;type=wdata\\033\\\\",
    );
    let kitty_read = "stty -echo -icanon; printf 'ready\\r\\nhello\\r\\n'; read _; \
                      printf 'written\\033]5522;type=read;dGV4dC9wbGFpbg==\\033\\\\'; read _; exec tr '\\033;' '\\n\\n'";
    // macOS gives the text that the prompt showed ("seeded"), Linux and Windows read again ("hello")
    let read = if cfg!(target_os = "macos") {
        "c2VlZGVk"
    } else {
        "aGVsbG8="
    };
    for (program, clipboard, shown) in [
        (COPIES_ON_ENTER, "program", "answered"),
        (&kitty, "program", "answered"),
        (kitty_read, "hello", read),
    ] {
        let mut f = fixture(cx, program, config("clipboard-read = ask\nclipboard-write = ask\n"));
        f.wait_painted("hello");
        f.focus();
        select_hello(&mut f);
        f.next_line_unpainted("written");
        for key in ["ctrl-shift-c", "enter"] {
            let copied = text_after(&mut f, STANDARD, |window, cx| {
                window.dispatch_keystroke(keystroke(key), cx);
            });
            assert_eq!(copied.as_deref(), Some("hello"), "{key}: {program}");
        }
        f.settle(Fixture::alert_open);
        f.answer_alert("Allow", false);
        f.settle(|f| offered(f, STANDARD).0.as_deref() == Some(clipboard));
        f.wait_painted(shown);
    }
}

/// A program that asks to write `program` at the first byte, and shows each later one. The terminal holds what it shows
/// until the prompt has its answer.
const ASKS_FOR_THE_CLIPBOARD: &str = "stty raw -echo; printf 'ready'; dd bs=1 count=1 >/dev/null 2>&1; \
                                      printf '\\033]52;c;cHJvZ3JhbQ==\\007'; exec cat -v";

/// A terminal under its window's alert, as the window's view draws them.
struct UnderAlert(Entity<TerminalView>);

impl Render for UnderAlert {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let alert = crate::modal::alert_layer(window.window_handle(), cx);
        div().size_full().child(self.0.clone()).children(alert)
    }
}

/// Runs the app, but presents no frame, until the prompt of [`ASKS_FOR_THE_CLIPBOARD`] is open.
fn prompt_off_screen(cx: &mut TestAppContext) -> Fixture<'_> {
    prompt_of(cx, ASKS_FOR_THE_CLIPBOARD)
}

fn prompt_of<'a>(cx: &'a mut TestAppContext, program: &str) -> Fixture<'a> {
    let keys = "clipboard-write = ask\nkeybind = ctrl+shift+v=paste_from_clipboard\n";
    let mut f = fixture(cx, program, config(keys));
    let view = f.view.clone();
    f.cx.update(|window, cx| window.replace_root(cx, |_, _| UnderAlert(view)));
    f.focus();
    f.cx.write_to_clipboard(ClipboardItem::new_string("mine".into()));
    f.pane().write(b"x").unwrap();
    let deadline = Instant::now() + DEADLINE;
    while !f.alert_open() {
        assert!(Instant::now() < deadline, "no prompt");
        std::thread::sleep(Duration::from_millis(5));
        f.cx.run_until_parked();
    }
    f
}

fn prompt_has_keyboard(f: &mut Fixture<'_>) -> bool {
    f.cx.update(|window, cx| {
        crate::modal::front_alert(window.window_handle(), cx)
            .is_some_and(|alert| alert.read(cx).holds_keyboard(window, cx))
    })
}

fn refocus_alert(f: &mut Fixture<'_>) {
    f.cx.update(crate::modal::refocus_alert);
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_key_and_a_paste_before_a_prompt_is_on_the_screen_go_to_the_program(cx: &mut TestAppContext) {
    let mut f = prompt_off_screen(cx);
    f.type_keys("enter ctrl-shift-v");
    assert!(f.alert_open() && !prompt_has_keyboard(&mut f));
    super::run_frame(f.cx);
    assert!(prompt_has_keyboard(&mut f), "the first frame with the prompt is enough");
    f.type_keys("enter");
    let text = f.cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(text.as_deref(), Some("program"), "Enter on the prompt allows");
    f.wait_painted("^Mmine");
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_key_from_before_the_prompt_was_on_the_screen_that_comes_late_goes_to_the_program(cx: &mut TestAppContext) {
    use crate::modal::clock::system::{INPUT, NOW};
    let mut f = prompt_off_screen(cx);
    NOW.set(Some(7));
    f.settle(prompt_has_keyboard);
    let (keymap, _) = parse_keymap("", &linux_defaults());
    keymap_dispatch::load_keymap(&keymap);
    let window = f.cx.update(|window, _| window.window_handle());
    keymap_dispatch::register_window(window, KeyOrigin::Window(uuid::Uuid::from_u128(1)));
    let _ = keymap_dispatch::take_fired();
    INPUT.set(7);
    f.type_keys("enter ctrl-shift-t ctrl-shift-v");
    let fired = keymap_dispatch::take_fired();
    assert!(matches!(&fired[..], [Fired::Builtin(action)] if action.name() == "new_session"));
    keymap_dispatch::unregister_window(window);
    assert!(f.alert_open());
    f.settle(prompt_has_keyboard);
    INPUT.set(8);
    f.type_keys("enter");
    let text = f.cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(text.as_deref(), Some("program"), "a later Enter allows");
    f.wait_painted("^Mmine");
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_late_key_goes_up_for_the_program_when_the_prompt_has_the_keyboard_again(cx: &mut TestAppContext) {
    use crate::modal::clock::system::{INPUT, NOW};
    // Kitty flags 11: each key as an escape code, with its release
    let program = ASKS_FOR_THE_CLIPBOARD.replace("printf 'ready'", "printf '\\033[>11uready'");
    let mut f = prompt_of(cx, &program);
    f.activate();
    NOW.set(Some(7));
    f.settle(prompt_has_keyboard);
    let press = |f: &mut Fixture<'_>, repeats| {
        keymap_dispatch::simulate_repeats(repeats);
        f.cx.update(|window, cx| window.dispatch_keystroke(keystroke("enter"), cx));
        keymap_dispatch::simulate_repeats(false);
    };
    INPUT.set(7);
    press(&mut f, false);
    f.settle(prompt_has_keyboard);
    INPUT.set(8);
    press(&mut f, true);
    assert!(f.alert_open(), "a held key answers nothing");
    press(&mut f, false);
    assert!(!f.alert_open(), "the next press answers");
    f.wait_painted("^[[13u^[[13;1:3u");
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_prompt_leaves_the_keyboard_to_the_terminal_while_older_input_waits(cx: &mut TestAppContext) {
    use crate::modal::clock::system::{NOW, WAITING};
    let mut f = prompt_off_screen(cx);
    NOW.set(Some(7));
    WAITING.set(Some(7));
    for _ in 0..4 {
        super::run_frame(f.cx);
    }
    refocus_alert(&mut f);
    assert!(f.alert_open() && !prompt_has_keyboard(&mut f));
    assert!(f.cx.update(|window, _| super::with_keyboard(window)).is_some());
    WAITING.set(Some(8));
    f.settle(prompt_has_keyboard);
}

/// As a dead key of Windows, of which the system makes the accent.
#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_late_key_that_the_terminal_leaves_to_the_system_gets_there(cx: &mut TestAppContext) {
    use crate::modal::clock::system::{INPUT, NOW};
    let mut f = prompt_off_screen(cx);
    NOW.set(Some(7));
    f.settle(prompt_has_keyboard);
    INPUT.set(7);
    f.cx.update(|window, cx| {
        let released_modifier = gpui_kit::Keystroke {
            key: "shift".to_owned(),
            ..Default::default()
        };
        let event = gpui_kit::KeyDownEvent {
            keystroke: released_modifier,
            is_held: false,
            prefer_character_input: false,
        };
        let result = window.dispatch_event(gpui_kit::PlatformInput::KeyDown(event), cx);
        assert!(result.propagate);
    });
    assert!(f.alert_open() && !prompt_has_keyboard(&mut f));
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_prompt_types_the_open_composition_into_the_terminal_and_takes_the_keyboard(cx: &mut TestAppContext) {
    use crate::modal::clock::system::{INPUT, NOW, WAITING};
    let mut f = prompt_off_screen(cx);
    let shared = f.view.read_with(f.cx, |view, _| Rc::clone(view.shared()));
    shared.set_preedit(Some("か".to_owned()));
    NOW.set(Some(7));
    WAITING.set(Some(7));
    super::run_frame(f.cx);
    assert!(shared.preedit().is_some(), "older input can still go into it");
    WAITING.set(None);
    super::run_frame(f.cx);
    assert!(prompt_has_keyboard(&mut f) && shared.preedit().is_none());
    INPUT.set(8);
    f.type_keys("enter");
    assert!(!f.alert_open(), "the first Enter answers");
    // the last two of its three bytes: cat on macOS prints the first one as it is
    f.wait_painted("M-^AM-^K");
}

/// The prompt is no key press: what is composed must not take the lead of a covered pane or close a held exit.
#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_prompt_drops_the_composition_and_the_accent_in_a_terminal_that_holds_its_keys(cx: &mut TestAppContext) {
    let (mut f, shared) = composing(cx);
    let pressed = Rc::new(std::cell::Cell::new(0));
    let counted = Rc::clone(&pressed);
    shared.hold_keys(Some(KeyHold::input_key(move || counted.set(counted.get() + 1))));
    let end = |f: &mut Fixture<'_>, accent: &str| {
        f.cx.update(|window, cx| crate::modal::guard::end_composition(accent, window, cx));
        f.cx.run_until_parked();
    };
    end(&mut f, "^");
    assert_eq!((shared.preedit(), pressed.get()), (None, 0));
    shared.hold_keys(None);
    end(&mut f, "~");
    f.wait_painted("~");
    assert!(!f.painted().contains(['に', '^']), "{}", f.painted());
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_selection_without_text_copies_nothing(cx: &mut TestAppContext) {
    let script = "printf 'ready\\r\\n     x'; exec sleep 30";
    let mut f = fixture(cx, script, config("copy-on-select = both\n"));
    f.wait_painted("x");
    seed_clipboards(&mut f);
    let shared = f.view.read_with(f.cx, |view, _| Rc::clone(view.shared()));
    let blank = || {
        let pane = shared.pane().unwrap();
        pane.select(GridPoint::viewport(0, 1), GridPoint::viewport(2, 1), false)
            .unwrap();
    };
    blank();
    shared.copy_on_select();
    run_queued(&f.terminal, f.cx);
    blank();
    let mut surface = super::TerminalSurface::new(Rc::clone(&shared));
    assert!(
        surface.binding_action("copy_to_clipboard:mixed"),
        "there is a selection"
    );
    run_queued(&f.terminal, f.cx);
    for location in [STANDARD, SELECTION] {
        let offered = offered(&mut f, location);
        assert!(is_seeded(&offered), "{location:?}: {offered:?}");
    }
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_middle_click_pastes_the_text_of_a_selection_without_its_html(cx: &mut TestAppContext) {
    let script = "stty -echo -icanon; printf 'ready\\r\\n\\033[31mhello\\033[0m\\r\\n'; exec cat";
    let mut f = fixture(cx, script, config(""));
    f.wait_painted("hello");
    f.click(1, 1, Modifiers::default());
    f.click(1, 1, Modifiers::default());
    run_queued(&f.terminal, f.cx);
    assert!(offered(&mut f, SELECTION).1.is_some_and(|html| html.contains("hello")));
    f.cx.simulate_mouse_down(Fixture::at(1, 1), MouseButton::Middle, Modifiers::default());
    f.cx.simulate_mouse_up(Fixture::at(1, 1), MouseButton::Middle, Modifiers::default());
    let shared = f.view.read_with(f.cx, |view, _| Rc::clone(view.shared()));
    let mut surface = super::TerminalSurface::new(shared);
    assert!(surface.binding_action("paste_from_selection"));
    f.wait_painted("hellohello");
    let painted = f.painted();
    assert_eq!(
        painted.lines().nth(2).map(str::trim_end),
        Some("hellohello"),
        "{painted}"
    );
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_large_selection_is_copied_at_once_without_its_html(cx: &mut TestAppContext) {
    let line = "0123456789".repeat(6);
    let script = format!("yes {line} | head -n 20000; printf 'ready'; exec sleep 30");
    let mut f = fixture(cx, &script, config("copy-on-select = both\n"));
    f.wait_painted("ready");
    let shared = f.view.read_with(f.cx, |view, _| Rc::clone(view.shared()));
    let expected = format!("{}ready", format!("{line}\n").repeat(20000));
    assert!(expected.len() > super::LARGE_COPY);
    // not by `assert_eq`, which prints both texts
    let is_expected = |text: Option<&str>| text == Some(expected.as_str());
    seed_clipboards(&mut f);
    assert!(shared.pane().unwrap().select_all().unwrap());
    shared.copy_on_select();
    // one pump, and nothing that waits for other work
    f.terminal.update(f.cx, Terminal::pump);
    for location in [STANDARD, SELECTION] {
        let (text, html) = offered(&mut f, location);
        assert!(is_expected(text.as_deref()), "{location:?}");
        assert!(html.is_none(), "{location:?}");
    }
    let mut surface = super::TerminalSurface::new(shared);
    assert!(surface.binding_action("copy_to_clipboard:mixed"));
    run_queued(&f.terminal, f.cx);
    let (text, html) = offered(&mut f, STANDARD);
    assert!(is_expected(text.as_deref()));
    // each page of Ghostty's memory has an element of its own, so the text is not in one piece
    let rows = html.map(|html| (html.matches(&line).count(), html.contains("ready")));
    assert_eq!(rows, Some((20000, true)));
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn toggling_mouse_reporting_lasts_past_the_next_event(cx: &mut TestAppContext) {
    let script = "stty -echo -icanon; printf '\\033[?1000hready\\r\\nhello\\r\\n'; exec cat -v";
    let mut f = fixture(cx, script, config(""));
    f.wait_painted("hello");
    let shared = f.view.read_with(f.cx, |view, _| Rc::clone(view.shared()));
    let mut surface = super::TerminalSurface::new(Rc::clone(&shared));
    assert!(ngterm_host::Surface::binding_action(
        &mut surface,
        "toggle_mouse_reporting"
    ));
    f.click(1, 1, Modifiers::default());
    f.click(1, 1, Modifiers::default());
    assert_eq!(f.selection().as_deref(), Some("hello"), "the mouse selects");
    assert!(!f.painted().contains("^[[M"), "nothing reported");
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn the_keymaps_chords_release_never_reaches_a_kitty_program(cx: &mut TestAppContext) {
    // Kitty flags 3: disambiguate and report event types (releases too)
    let script = "stty -echo -icanon; printf '\\033[>3uready\\r\\n'; exec cat -v";
    let mut f = fixture(cx, script, config(""));
    let (keymap, _) = parse_keymap("command \"e\" ctrl+e true\n", &linux_defaults());
    keymap_dispatch::load_keymap(&keymap);
    let window = f.cx.update(|window, _| window.window_handle());
    keymap_dispatch::register_window(window, KeyOrigin::Window(uuid::Uuid::from_u128(2)));
    f.focus();
    f.type_keys("ctrl-e x");
    // x's press and its release (event type 3) arrive; nothing of Ctrl+E (code 101)
    f.wait_painted("120;1:3u");
    let painted = f.painted();
    assert!(!painted.contains("101"), "{painted}");
    keymap_dispatch::unregister_window(window);
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn an_all_binding_changes_every_terminals_key_tables(cx: &mut TestAppContext) {
    let binds = "keybind = vim/j=text:J\nkeybind = all:ctrl+t=activate_key_table:vim\n";
    let mut f = fixture(cx, "printf 'ready'; exec sleep 30", config(binds));
    // a second terminal with an owner view in the same app
    let dir = tempfile::tempdir().unwrap();
    let command = command("printf 'second'; exec sleep 30", dir.path());
    let spawn: super::Spawn = Box::new(move |config: PaneConfig| Pane::spawn(&command, &config));
    let spec = TerminalSpec {
        remote_host: None,
        token: "second".into(),
        live: false,
        font_size: None,
    };
    let second =
        f.cx.update(|_, cx| cx.new(|cx| Terminal::new(spec, config(binds), spawn, cx)));
    let other =
        f.cx.update(|_, cx| cx.new(|cx| TerminalView::new(&second, ViewRole::Owner, cx)));
    f.focus();
    f.type_keys("ctrl-t");
    let tables = |view: &Entity<TerminalView>, f: &mut Fixture<'_>| {
        view.read_with(f.cx, |view, _| {
            view.keys
                .keyboard
                .active_tables()
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
    };
    let own = f.view.clone();
    assert_eq!(tables(&own, &mut f), ["vim"]);
    assert_eq!(tables(&other, &mut f), ["vim"], "the other terminal's keyboard too");
}

/// A terminal with `config` running `script`, for a window of its own making.
fn new_terminal(
    cx: &mut TestAppContext,
    token: &str,
    script: &str,
    dir: &Path,
    config: TerminalConfig,
) -> Entity<Terminal> {
    let command = command(script, dir);
    let spawn: super::Spawn = Box::new(move |config: PaneConfig| Pane::spawn(&command, &config));
    let spec = TerminalSpec {
        remote_host: None,
        token: token.into(),
        live: false,
        font_size: None,
    };
    cx.new(|cx| Terminal::new(spec, config, spawn, cx))
}

/// Runs the app until `view` paints `needle` (the pane's threads run meanwhile), or fails; what it painted.
fn wait_view(view: &Entity<TerminalView>, needle: &str, cx: &mut VisualTestContext) -> String {
    let deadline = Instant::now() + DEADLINE;
    loop {
        super::run_frame(cx);
        let text = view.read_with(cx, |view, _| {
            view.painted().map(|frame| frame.lines().join("\n")).unwrap_or_default()
        });
        if text.contains(needle) {
            return text;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {needle}:\n{text}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Two terminals' owner views side by side in one window.
struct Pair {
    left: Entity<TerminalView>,
    right: Entity<TerminalView>,
}

impl Render for Pair {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .child(div().w(px(300.)).h(px(200.)).child(self.left.clone()))
            .child(div().w(px(300.)).h(px(200.)).child(self.right.clone()))
    }
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn candidate_positions_reach_platform_on_pane_focus_and_output(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().unwrap();
    let first = new_terminal(cx, "first", "printf 'ready'; exec cat", dir.path(), config(""));
    let second = new_terminal(
        cx,
        "second",
        "stty -echo -icanon; printf 'ready'; dd bs=1 count=1 >/dev/null 2>&1; printf '\\033[3;8Hmoved'; exec cat",
        dir.path(),
        config(""),
    );
    let (pair, cx) = cx.add_window_view(|_, cx| Pair {
        left: cx.new(|cx| TerminalView::new(&first, ViewRole::Owner, cx)),
        right: cx.new(|cx| TerminalView::new(&second, ViewRole::Owner, cx)),
    });
    cx.simulate_scale_factor_change(1.0);
    cx.simulate_resize(size(px(640.), px(480.)));
    let (left, right) = pair.read_with(cx, |pair, _| (pair.left.clone(), pair.right.clone()));
    wait_view(&left, "ready", cx);
    wait_view(&right, "ready", cx);
    let focus = |view: &Entity<TerminalView>, cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            window.activate_window();
            window.focus(&view.read(cx).focus.clone(), cx);
        });
        cx.run_until_parked();
        cx.update(Window::simulate_next_frame);
    };
    #[cfg(target_os = "linux")]
    let rectangle = |x: f32, y: f32| gpui_kit::Bounds::new(point(px(x + 5.), px(y)), size(px(1.), px(21.)));
    #[cfg(any(target_os = "macos", windows))]
    let rectangle = |x: f32, y: f32| gpui_kit::Bounds::new(point(px(x), px(y)), size(px(10.), px(21.)));
    focus(&left, cx);
    assert_eq!(cx.ime_positions().last(), Some(&rectangle(52., 2.)));
    let before_switch = cx.ime_positions().len();
    focus(&right, cx);
    assert!(
        cx.ime_positions().len() > before_switch,
        "pane switch must push to the platform"
    );
    assert_eq!(cx.ime_positions().last(), Some(&rectangle(352., 2.)));
    // Output can move the cursor before any preedit Done or IME enable event.
    second.read_with(cx, |terminal, _| terminal.shared.pane().unwrap().write(b"x").unwrap());
    wait_view(&right, "moved", cx);
    cx.update(Window::simulate_next_frame);
    assert_eq!(cx.ime_positions().last(), Some(&rectangle(422., 44.)));
    focus(&left, cx);
    assert_eq!(cx.ime_positions().last(), Some(&rectangle(52., 2.)));
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn an_all_end_key_sequence_flushes_each_terminals_keys_before_its_chained_action(cx: &mut TestAppContext) {
    let binds = "keybind = a>b=ignore\nkeybind = all:ctrl+t=end_key_sequence\nkeybind = chain=text:X\n";
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().unwrap();
    let mut terminal = |token: &str| {
        let script = format!("stty -echo -icanon; printf '{token}\\r\\n'; exec cat");
        new_terminal(cx, token, &script, dir.path(), config(binds))
    };
    let (first, second) = (terminal("first"), terminal("second"));
    let (pair, cx) = cx.add_window_view(|_, cx| Pair {
        left: cx.new(|cx| TerminalView::new(&first, ViewRole::Owner, cx)),
        right: cx.new(|cx| TerminalView::new(&second, ViewRole::Owner, cx)),
    });
    cx.simulate_scale_factor_change(1.0);
    cx.simulate_resize(size(px(640.), px(480.)));
    let (left, right) = pair.read_with(cx, |pair, _| (pair.left.clone(), pair.right.clone()));
    wait_view(&left, "first", cx);
    wait_view(&right, "second", cx);
    let press = |view: &Entity<TerminalView>, key: &str, cx: &mut VisualTestContext| {
        let view = view.clone();
        let keystroke = keystroke(key);
        cx.update(|window, cx| {
            let focus = view.read(cx).focus.clone();
            window.focus(&focus, cx);
            window.dispatch_keystroke(keystroke.clone(), cx);
        });
        cx.simulate_event(gpui_kit::KeyUpEvent { keystroke });
        cx.run_until_parked();
    };
    // `a` starts a sequence in the right terminal and waits there
    press(&right, "a", cx);
    // Ctrl+T in the left one ends every sequence, then types X everywhere: the held `a` comes first, as in Ghostty
    press(&left, "ctrl-t", cx);
    wait_view(&left, "X", cx);
    let text = wait_view(&right, "X", cx);
    assert!(text.contains("aX"), "{text}");

    // the held `a` is the first key of a pane that holds a question, so only the question gets it
    let shared = right.read_with(cx, |view, _| Rc::clone(view.shared()));
    let handed_back = Rc::default();
    holder(&shared, &handed_back)();
    press(&right, "a", cx);
    assert_eq!(handed_back.get(), 0, "the sequence is still open");
    press(&left, "ctrl-t", cx);
    assert_eq!(handed_back.get(), 1);
    wait_view(&right, "aXX", cx);
}

/// A terminal with an opaque panel drawn over its top left corner, as an overlay covers it.
struct Covered {
    view: Entity<TerminalView>,
}

impl Render for Covered {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .relative()
            .child(self.view.clone())
            .child(div().absolute().top_0().left_0().w(px(200.)).h(px(100.)).occlude())
    }
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn focus_follows_mouse_asks_nothing_through_an_overlay(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().unwrap();
    let terminal = new_terminal(
        cx,
        "covered",
        "printf 'ready'; exec sleep 30",
        dir.path(),
        config("focus-follows-mouse = true\n"),
    );
    let events: Events = Rc::default();
    let seen = Rc::clone(&events);
    cx.update(|cx| {
        cx.subscribe(&terminal, move |_, event: &TerminalEvent, _| {
            seen.borrow_mut().push(event.clone());
        })
        .detach();
    });
    let (covered, cx) = cx.add_window_view(|_, cx| Covered {
        view: cx.new(|cx| TerminalView::new(&terminal, ViewRole::Owner, cx)),
    });
    cx.simulate_scale_factor_change(1.0);
    cx.simulate_resize(size(px(640.), px(480.)));
    let view = covered.read_with(cx, |covered, _| covered.view.clone());
    wait_view(&view, "ready", cx);
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    let asked = || {
        events
            .borrow()
            .iter()
            .filter(|event| **event == TerminalEvent::FocusFollowsMouse)
            .count()
    };
    // under the overlay, over the terminal's grid
    cx.simulate_mouse_move(point(px(50.), px(50.)), None, Modifiers::default());
    cx.run_until_parked();
    assert_eq!(asked(), 0, "the overlay holds the pointer");
    cx.simulate_mouse_move(point(px(300.), px(300.)), None, Modifiers::default());
    cx.run_until_parked();
    assert_eq!(asked(), 1, "the terminal itself asks");
}

/// A terminal running `script` (which prints `ready`) under [`Covered`]'s overlay in a 640x480 test window.
fn covered<'a>(
    cx: &'a mut TestAppContext,
    script: &str,
    dir: &Path,
) -> (Entity<TerminalView>, &'a mut VisualTestContext) {
    cx.executor().allow_parking();
    let terminal = new_terminal(cx, "covered", script, dir, config(""));
    let (covered, cx) = cx.add_window_view(|_, cx| Covered {
        view: cx.new(|cx| TerminalView::new(&terminal, ViewRole::Owner, cx)),
    });
    cx.simulate_scale_factor_change(1.0);
    cx.simulate_resize(size(px(640.), px(480.)));
    let view = covered.read_with(cx, |covered, _| covered.view.clone());
    wait_view(&view, "ready", cx);
    (view, cx)
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_program_tracking_every_motion_hears_none_through_an_overlay(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let script = "stty -echo -icanon; printf '\\033[?1003hready\\r\\n'; exec cat -v";
    let (view, cx) = covered(cx, script, dir.path());
    // under the overlay, over the terminal's grid; then over the terminal itself
    cx.simulate_mouse_move(Fixture::at(5, 1), None, Modifiers::default());
    cx.run_until_parked();
    cx.simulate_mouse_move(Fixture::at(30, 10), None, Modifiers::default());
    // the uncovered cell's motion, whole: the report can arrive in more than one read
    let painted = wait_view(&view, "^[[MC?+", cx);
    // the pty keeps the order: a report of the covered move would show before the uncovered one's
    assert_eq!(painted.matches("^[[M").count(), 1, "{painted}");
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_link_under_an_overlay_is_not_hovered(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let script = "printf 'ready\\r\\nsee https://example.com/a-long-path-past-it'; exec sleep 30";
    let (view, cx) = covered(cx, script, dir.path());
    wait_view(&view, "past-it", cx);
    cx.simulate_mouse_move(Fixture::at(10, 1), None, Modifiers::control());
    cx.run_until_parked();
    assert!(
        view.read_with(cx, |view, _| view.hovered_link().is_none()),
        "the overlay holds the pointer"
    );
    cx.simulate_mouse_move(Fixture::at(30, 1), None, Modifiers::control());
    cx.run_until_parked();
    let hovered = view.read_with(cx, |view, _| view.hovered_link().map(|link| link.url.clone()));
    assert_eq!(hovered.as_deref(), Some("https://example.com/a-long-path-past-it"));
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn adjacent_hyperlinks_stay_apart_and_a_short_repeat_interval_counts_no_double_click(cx: &mut TestAppContext) {
    let script = "printf 'ready\\r\\n\\033]8;;https://a.test\\033\\\\aaa\\033]8;;https://b.test\\033\\\\bbb\\033]8;;\\033\\\\ x y'; \
                  exec sleep 30";
    let mut f = fixture(cx, script, config("click-repeat-interval = 1\n"));
    f.wait_painted("aaabbb");
    f.cx.simulate_mouse_move(Fixture::at(4, 1), None, Modifiers::control());
    let link = f
        .view
        .read_with(f.cx, |view, _| view.hovered_link().cloned())
        .expect("a link");
    assert_eq!(
        (link.url.as_str(), link.cells.as_slice()),
        ("https://b.test", &[(1, 3, 5)][..])
    );
    // two clicks 50 ms apart are two single clicks under a 1 ms repeat interval
    f.click(7, 1, Modifiers::default());
    std::thread::sleep(Duration::from_millis(50));
    f.click(7, 1, Modifiers::default());
    assert_eq!(f.selection(), None, "no word selected");
}

#[test]
fn a_native_key_carries_the_lock_keys() {
    let native = NativeKey {
        keycode: 44,
        locks: ngterm_core::ghostty_config::binds::Mods::CAPS_LOCK | ngterm_core::ghostty_config::binds::Mods::NUM_LOCK,
        text: "J".into(),
        unshifted: Some('j'),
        ascii_layout: true,
        ..NativeKey::default()
    };
    let stroke = KeyStroke::new(&keystroke("j"), &Source::Native(native), false);
    let mods = ngterm_core::ghostty_config::binds::Mods::CAPS_LOCK | ngterm_core::ghostty_config::binds::Mods::NUM_LOCK;
    assert!(stroke.mods.contains(mods));
    let repeat = NativeKey {
        keycode: 44,
        repeat: true,
        ..NativeKey::default()
    };
    assert_eq!(
        KeyStroke::new(&keystroke("j"), &Source::Native(repeat), false).action,
        ngterm_core::ghostty_config::binds::KeyAction::Repeat
    );
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn the_pointer_asks_for_focus_under_focus_follows_mouse(cx: &mut TestAppContext) {
    let script = "printf 'ready\\r\\none;two'; exec sleep 30";
    let mut f = fixture(
        cx,
        script,
        config("focus-follows-mouse = true\nselection-word-chars = \" \"\n"),
    );
    f.wait_painted("one;two");
    let asked = |f: &Fixture<'_>| {
        f.events
            .borrow()
            .iter()
            .filter(|event| **event == TerminalEvent::FocusFollowsMouse)
            .count()
    };
    // an inactive window asks for nothing
    f.cx.simulate_mouse_move(Fixture::at(2, 1), None, Modifiers::default());
    f.cx.run_until_parked();
    assert_eq!(asked(&f), 0);
    f.activate();
    // a button held down (a drag begun in another view) asks for nothing
    f.cx.simulate_mouse_move(Fixture::at(2, 1), Some(MouseButton::Left), Modifiers::default());
    f.cx.run_until_parked();
    assert_eq!(asked(&f), 0);
    f.cx.simulate_mouse_move(Fixture::at(3, 1), None, Modifiers::default());
    f.cx.simulate_mouse_move(Fixture::at(4, 1), None, Modifiers::default());
    f.cx.run_until_parked();
    assert_eq!(asked(&f), 1, "once per entry");
    // focused, it asks no more
    f.focus();
    f.cx.simulate_mouse_move(Fixture::at(5, 1), None, Modifiers::default());
    f.cx.run_until_parked();
    assert_eq!(asked(&f), 1);
    // selection-word-chars reaches the double click
    f.click(1, 1, Modifiers::default());
    f.click(1, 1, Modifiers::default());
    assert_eq!(f.selection().as_deref(), Some("one;two"));
}

#[test]
fn physical_return_and_caps_lock_keep_the_native_record() {
    let native = NativeKey {
        keycode: 36,
        text: "\r".into(),
        ascii_layout: true,
        ..NativeKey::default()
    };
    let stroke = KeyStroke::new(&keystroke("enter"), &Source::Native(native), false);
    assert_eq!(stroke.key.name(), "enter");
    assert_eq!(stroke.text, "\r");
    let caps = NativeKey {
        keycode: 38,
        text: "A".into(),
        locks: ngterm_core::ghostty_config::binds::Mods::CAPS_LOCK,
        unshifted: Some('a'),
        ..NativeKey::default()
    };
    let stroke = KeyStroke::new(&keystroke("a"), &Source::Native(caps), false);
    assert_eq!(stroke.text, "A");
    assert!(
        stroke
            .mods
            .contains(ngterm_core::ghostty_config::binds::Mods::CAPS_LOCK)
    );
}

#[cfg(target_os = "macos")]
#[test]
fn option_as_alt_selects_the_configured_side_and_unmodified_text() {
    use ngterm_core::ghostty_config::MacosOptionAsAlt as Mode;
    for right in [false, true] {
        let native = NativeKey {
            keycode: 26, // E
            text: "´".into(),
            without_option: Some("e".into()),
            modifiers: Modifiers {
                alt: true,
                ..Modifiers::default()
            },
            consumed: Modifiers {
                alt: true,
                ..Modifiers::default()
            },
            composing: true,
            sides: if right {
                ngterm_term::ModSides::ALT
            } else {
                ngterm_term::ModSides::empty()
            },
            ..NativeKey::default()
        };
        let stroke = KeyStroke::new(&keystroke("alt-e"), &Source::Native(native), false);
        let unread = || -> Option<String> { panic!("an explicit value reads no layout") };
        for mode in [Mode::Off, Mode::Both, Mode::Left, Mode::Right] {
            let normalized = stroke.with_option_as_alt_on(Some(mode), unread);
            assert_eq!(normalized.option_as_alt, mode.applies(right));
            assert_eq!(normalized.composing, !mode.applies(right));
            assert_eq!(normalized.text, if mode.applies(right) { "e" } else { "´" });
            assert_eq!(
                normalized
                    .consumed
                    .contains(ngterm_core::ghostty_config::binds::Mods::ALT),
                !mode.applies(right)
            );
        }
    }
}

#[cfg(target_os = "macos")]
#[test]
fn an_unset_option_as_alt_reads_the_layout_of_each_option_key() {
    let native = |alt: bool| NativeKey {
        keycode: 39, // S
        text: if alt { "ß" } else { "s" }.into(),
        without_option: Some("s".into()),
        modifiers: Modifiers {
            alt,
            ..Modifiers::default()
        },
        consumed: Modifiers {
            alt,
            ..Modifiers::default()
        },
        ..NativeKey::default()
    };
    let option_s = KeyStroke::new(&keystroke("alt-s"), &Source::Native(native(true)), false);
    for (layout, alt) in [
        ("com.apple.keylayout.US", true),
        ("com.apple.keylayout.USInternational", true),
        ("com.apple.keylayout.German", false),
        ("com.apple.keylayout.ABC", false),
    ] {
        let mut reads = 0;
        let normalized = option_s.with_option_as_alt_on(None, || {
            reads += 1;
            Some(layout.into())
        });
        assert_eq!(reads, 1, "{layout}");
        assert_eq!(normalized.option_as_alt, alt, "{layout}");
        assert_eq!(normalized.text, if alt { "s" } else { "ß" }, "{layout}");
    }
    assert!(!option_s.with_option_as_alt_on(None, || None).option_as_alt);
    let plain_s = KeyStroke::new(&keystroke("s"), &Source::Native(native(false)), false);
    let unread = || -> Option<String> { panic!("a key without Option reads no layout") };
    assert!(!plain_s.with_option_as_alt_on(None, unread).option_as_alt);
}

#[cfg(windows)]
#[test]
fn a_keystroke_outside_native_dispatch_uses_the_fallback_source() {
    assert_eq!(input::current_source(&keystroke("ctrl-a")), Source::Keystroke);
    assert_eq!(input::current_source(&keystroke("enter")), Source::Keystroke);
}

#[test]
fn synthetic_navigation_keys_keep_their_physical_positions_and_space_binds_by_name() {
    for (name, physical) in [
        ("delete", "delete"),
        ("insert", "insert"),
        ("home", "home"),
        ("end", "end"),
        ("pagedown", "page_down"),
    ] {
        let stroke = KeyStroke::new(&keystroke(name), &Source::Keystroke, false);
        assert_eq!(stroke.key.name(), physical, "{name}");
        assert_eq!(stroke.unshifted, None, "navigation keys do not type a character");
    }
    let space = KeyStroke::new(&keystroke("space"), &Source::Keystroke, false);
    assert_eq!(input::chord(&space).unwrap().key, "space");
}

#[test]
fn text_without_an_ime_character_and_native_keys_without_a_position_keep_their_identity() {
    let key = Keystroke {
        key: "é".into(),
        key_char: None,
        ..Keystroke::default()
    };
    let text = KeyStroke::new(&key, &Source::Text, false);
    assert_eq!(text.text, "é", "committed text can arrive without key_char");
    assert_eq!(text.key.name(), "unidentified");
    let source = Source::Native(NativeKey {
        text: "é".into(),
        repeat: true,
        composing: true,
        ..NativeKey::default()
    });
    let repeat = KeyStroke::new(&key, &source, false);
    let release = KeyStroke::new(&key, &source, true);
    assert_eq!(
        repeat.identity, text.identity,
        "the same key name identifies an unpositioned key"
    );
    assert_eq!(
        release.identity, repeat.identity,
        "release still identifies the held key"
    );
    assert_ne!(
        repeat.identity,
        KeyStroke::new(&keystroke("a"), &source, false).identity
    );
    assert_eq!(repeat.action, ngterm_core::ghostty_config::binds::KeyAction::Repeat);
    assert_eq!(release.action, ngterm_core::ghostty_config::binds::KeyAction::Release);
    assert!(repeat.composing);
    assert!(!release.composing);
}

#[test]
fn bare_modifiers_are_not_chords_and_the_keypad_enter_is_submit() {
    for code in [37, 50, 64, 133] {
        let native = Source::Native(NativeKey {
            keycode: code,
            ..NativeKey::default()
        });
        let stroke = KeyStroke::new(&keystroke("a"), &native, false);
        assert!(stroke.key.is_modifier());
        assert_eq!(input::chord(&stroke), None, "a modifier alone has no chord");
    }
    let native = Source::Native(NativeKey {
        keycode: 104,
        text: "\r".into(),
        ..NativeKey::default()
    });
    let enter = KeyStroke::new(&keystroke("enter"), &native, false);
    assert_eq!(enter.key.name(), "numpad_enter");
    assert_eq!(
        input::status_keystroke(&enter),
        ngterm_core::model::StatusKeystroke::Submit
    );
    assert_eq!(input::chord(&enter).unwrap().key, "return");
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn session_links_keep_their_target_with_ctrl_and_ctrl_shift_in_browser_mode(cx: &mut TestAppContext) {
    let raw = "ngterm://session/0F5C1E2A-3B4D-4E6F-8A9B-0C1D2E3F4A5B";
    let script = format!("printf 'ready\\r\\nsee \\033]8;;{raw}\\033\\\\here\\033]8;;\\033\\\\'; exec sleep 30");
    let mut f = fixture(cx, &script, config(""));
    f.wait_painted("here");
    link_owner(&mut f, true, LinkOpenMode::Browser);
    f.click(0, 0, Modifiers::default());
    f.click(0, 0, Modifiers::default());
    assert_eq!(f.selection().as_deref(), Some("ready"));
    std::thread::sleep(Duration::from_millis(600));
    for chord in [
        CTRL_SHIFT,
        Modifiers::control(),
        Modifiers {
            platform: true,
            ..Modifiers::default()
        },
        SUPER_SHIFT,
    ] {
        f.events.borrow_mut().clear();
        f.cx.simulate_mouse_move(Fixture::at(5, 1), None, chord);
        f.click(5, 1, chord);
        f.cx.run_until_parked();
        assert_eq!(opened_links(&f), [open_osc8(raw, false)]);
    }
}

// ---------------------------------------------------------------------------------------------------------------
// the hovered link's target (upstream's `LinkHoverLabel`, #1001)

/// A detected URL on row 1 and an OSC 8 link on row 2, whose text says another site than its target.
const HOVER_SCRIPT: &str = "printf 'ready\\r\\nsee https://example.com/p\\r\\n\\033]8;;https://target.test/x\\033\\\\example.org\\033]8;;\\033\\\\\\r\\n'; exec cat";

fn link_label(f: &mut Fixture<'_>) -> Option<String> {
    f.view.read_with(f.cx, |view, _| view.link_label())
}

fn link_hovers(f: &Fixture<'_>) -> Vec<Option<String>> {
    f.events
        .borrow()
        .iter()
        .filter_map(|event| match event {
            TerminalEvent::LinkHover(url) => Some(url.clone()),
            _ => None,
        })
        .collect()
}

/// The text the label's accessibility node gives a screen reader on Linux (AT-SPI reads a label's value).
fn label_node(f: &mut Fixture<'_>) -> Option<String> {
    f.cx.activate_a11y();
    super::run_frame(f.cx);
    drawn_label(f)
}

/// The label's text in the accessibility tree of the frame drawn last, with no new frame drawn for it.
fn drawn_label(f: &mut Fixture<'_>) -> Option<String> {
    let tree = f.cx.a11y_tree_update().expect("the window's accessibility tree");
    tree.nodes
        .iter()
        .find(|(_, node)| node.author_id() == Some(super::link_label::ID))
        .map(|(_, node)| node.value().unwrap_or_default().to_owned())
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_link_hovered_with_the_modifier_shows_its_target_until_the_modifier_goes(cx: &mut TestAppContext) {
    let mut f = fixture(cx, HOVER_SCRIPT, config(""));
    f.wait_painted("example.org");
    f.focus();
    f.cx.simulate_mouse_move(Fixture::at(8, 1), None, Modifiers::default());
    assert_eq!(link_label(&mut f), None);

    f.cx.simulate_modifiers_change(Modifiers::control());
    assert_eq!(link_label(&mut f).as_deref(), Some("https://example.com/p"));
    assert_eq!(label_node(&mut f).as_deref(), Some("https://example.com/p"));
    f.cx.simulate_mouse_move(Fixture::at(3, 2), None, Modifiers::control());
    assert_eq!(
        link_label(&mut f).as_deref(),
        Some("https://target.test/x"),
        "an OSC 8 link shows its target"
    );
    f.cx.simulate_modifiers_change(Modifiers::default());
    assert_eq!(link_label(&mut f), None);
    assert_eq!(label_node(&mut f), None);
    assert_eq!(
        link_hovers(&f),
        [
            Some("https://example.com/p".to_owned()),
            Some("https://target.test/x".to_owned()),
            None
        ]
    );
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn leaving_the_window_clears_the_target_and_a_modifier_pressed_outside_brings_none(cx: &mut TestAppContext) {
    let mut f = fixture(cx, HOVER_SCRIPT, config(""));
    f.wait_painted("example.org");
    f.focus();
    f.cx.simulate_mouse_move(Fixture::at(8, 1), None, Modifiers::control());
    assert_eq!(link_label(&mut f).as_deref(), Some("https://example.com/p"));

    f.cx.simulate_event(gpui_kit::MouseExitEvent {
        position: point(px(-1.), px(-1.)),
        pressed_button: None,
        modifiers: Modifiers::control(),
    });
    assert_eq!(link_label(&mut f), None);
    assert!(f.view.read_with(f.cx, |view, _| view.hovered_link().is_none()));
    f.cx.simulate_modifiers_change(Modifiers::default());
    f.cx.simulate_modifiers_change(Modifiers::control());
    assert_eq!(link_label(&mut f), None);
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn link_previews_decides_which_links_show_their_target(cx: &mut TestAppContext) {
    for (value, url, osc8) in [
        ("false", None, None),
        ("osc8", None, Some("https://target.test/x")),
        ("true", Some("https://example.com/p"), Some("https://target.test/x")),
    ] {
        let mut f = fixture(cx, HOVER_SCRIPT, config(&format!("link-previews = {value}\n")));
        f.wait_painted("example.org");
        f.cx.simulate_mouse_move(Fixture::at(8, 1), None, Modifiers::control());
        assert!(
            f.view.read_with(f.cx, |view, _| view.hovered_link().is_some()),
            "{value}: still a link"
        );
        assert_eq!(link_label(&mut f).as_deref(), url, "{value}");
        f.cx.simulate_mouse_move(Fixture::at(3, 2), None, Modifiers::control());
        assert_eq!(link_label(&mut f).as_deref(), osc8, "{value}");
        f.cx.simulate_mouse_move(Fixture::at(0, 0), None, Modifiers::control());
    }
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_session_link_shows_the_session_its_owner_names_until_the_pointer_moves_on(cx: &mut TestAppContext) {
    let link = "ngterm://session/00000000-0000-0000-0000-000000000007";
    let script = format!(
        "printf 'ready\\r\\n\\033]8;;{link}\\033\\\\build\\033]8;;\\033\\\\\\r\\nsee https://example.com/p\\r\\n'; exec cat"
    );
    let mut f = fixture(cx, &script, config(""));
    f.wait_painted("example.com/p");
    f.cx.simulate_mouse_move(Fixture::at(2, 1), None, Modifiers::control());
    assert_eq!(link_label(&mut f).as_deref(), Some(link));
    assert_eq!(
        f.view
            .read_with(f.cx, |view, _| view.link_target().map(str::to_owned))
            .as_deref(),
        Some(link)
    );

    let view = f.view.clone();
    f.cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.name_link_session("https://other.test/", Some("stale".into()), cx);
        });
    });
    assert_eq!(
        link_label(&mut f).as_deref(),
        Some(link),
        "a name for another link is dropped"
    );
    f.cx.update(|_, cx| view.update(cx, |view, cx| view.name_link_session(link, Some("build".into()), cx)));
    assert_eq!(link_label(&mut f).as_deref(), Some("Session: build"));
    f.cx.simulate_mouse_move(Fixture::at(8, 2), None, Modifiers::control());
    assert_eq!(link_label(&mut f).as_deref(), Some("https://example.com/p"));
    f.cx.simulate_mouse_move(Fixture::at(2, 1), None, Modifiers::control());
    assert_eq!(
        link_label(&mut f).as_deref(),
        Some(link),
        "the name waits for the owner again"
    );
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_view_under_a_hud_with_the_pointer_shows_no_target_and_one_drawn_above_draws_none(cx: &mut TestAppContext) {
    let mut f = fixture(cx, HOVER_SCRIPT, config(""));
    f.wait_painted("example.org");
    let hud = Rc::new(std::cell::Cell::new(false));
    let view = f.view.clone();
    f.cx.update(|_, cx| view.update(cx, |view, _| view.share_hud_pointer(&hud)));
    f.cx.simulate_mouse_move(Fixture::at(8, 1), None, Modifiers::control());
    assert_eq!(link_label(&mut f).as_deref(), Some("https://example.com/p"));
    hud.set(true);
    assert_eq!(link_label(&mut f), None);
    hud.set(false);
    assert_eq!(link_label(&mut f).as_deref(), Some("https://example.com/p"));

    f.cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.set_label_above(true);
            cx.notify();
        });
    });
    assert_eq!(label_node(&mut f), None, "another layer draws it");
    assert_eq!(link_label(&mut f).as_deref(), Some("https://example.com/p"));
}

/// Ghostty's `Surface.keyCallback`: the bindings operate over an exit that waits for a key, and a key that encodes
/// closes it.
#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_held_exit_takes_a_key_only_where_it_has_input_for_the_program(cx: &mut TestAppContext) {
    use ngterm_core::ghostty_config::binds::KeyAction;

    let binds = "keybind = ctrl+g=text:one\nkeybind = ctrl+j=ignore\nkeybind = ctrl+b>c=clear_screen\n\
                 keybind = unconsumed:ctrl+k=scroll_to_bottom\nkeybind = performable:ctrl+l=copy_to_clipboard\n\
                 keybind = ctrl+shift+k=clear_screen\n";
    let mut f = fixture_host(cx, ECHO, config(binds), Some("remote".to_owned()));
    f.cx.write_to_clipboard(ClipboardItem::new_string("never-pasted".into()));
    f.focus();
    let shared = f.view.read_with(f.cx, |view, _| Rc::clone(view.shared()));
    let closed = Rc::new(std::cell::Cell::new(0));
    let counted = Rc::clone(&closed);
    shared.hold_keys(Some(KeyHold::input_key(move || counted.set(counted.get() + 1))));

    for keys in ["ctrl-shift-k", "ctrl-g", "ctrl-j", "ctrl-b c"] {
        f.type_keys(keys);
        assert_eq!(closed.get(), 0, "{keys} is a binding");
    }
    let shift = NativeKey {
        keycode: 50,
        ..NativeKey::default()
    };
    let press = |f: &mut Fixture<'_>, stroke: KeyStroke| {
        let view = f.view.clone();
        f.cx.update(|window, cx| view.update(cx, |view, cx| view.key_down(&stroke, window, cx)))
    };
    assert!(press(
        &mut f,
        KeyStroke::new(&keystroke("shift"), &Source::Native(shift), false)
    ));
    assert_eq!(closed.get(), 0, "a modifier alone");

    for (count, keys) in (1..).zip(["a", "ctrl-k", "ctrl-l", "ctrl-b x", "ctrl-v", "escape"]) {
        f.type_keys(keys);
        assert_eq!(closed.get(), count, "{keys} has input");
    }
    let mut repeat = KeyStroke::new(&keystroke("a"), &Source::Keystroke, false);
    repeat.action = KeyAction::Repeat;
    assert!(press(&mut f, repeat));
    assert_eq!(closed.get(), 7, "a key that was down when the program ended");
    run_queued(&f.terminal, f.cx);
    assert!(!f.painted().contains("never-pasted"));
}

/// The terminal as a screen reader finds it: the focused node, its text, its caret and the selected text.
fn read_aloud(f: &mut Fixture<'_>) -> Option<(String, usize, String)> {
    super::run_frame(f.cx);
    let update = f.cx.a11y_tree_update().expect("the window's accessibility tree");
    let tree = accesskit_consumer::Tree::new(update, true);
    let terminal = tree.state().focus()?;
    let caret = terminal.text_selection_focus()?.to_global_usv_index();
    let selected = terminal.text_selection()?.text();
    Some((terminal.document_range().text(), caret, selected))
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_screen_reader_reads_the_focused_terminals_text_caret_and_selection(cx: &mut TestAppContext) {
    let mut f = fixture(
        cx,
        "printf 'ready\\r\\n$ ls '; read _; printf 'done'; exec cat",
        config(""),
    );
    f.focus();
    super::run_frame(f.cx);
    assert!(
        f.view.read_with(f.cx, |view, _| view.text_tree.take()).is_none(),
        "a window that nobody reads builds no text"
    );
    f.cx.activate_a11y();
    let (text, caret, selected) = read_aloud(&mut f).expect("the terminal has text");
    let rows = f.pane().frame().frame.rows.len();
    assert_eq!(text.trim_end_matches('\n'), "ready\n$ ls ");
    assert_eq!(text.matches('\n').count(), rows - 1, "a line for each row");
    assert_eq!((caret, selected.as_str()), ("ready\n$ ls ".len(), ""));

    f.pane().select_all().unwrap();
    f.settle(|f| read_aloud(f).is_some_and(|(_, _, selected)| selected == "ready\n$ ls"));

    f.pane().write(b"\r").unwrap();
    f.wait_painted("done");
    let (text, _, _) = read_aloud(&mut f).unwrap();
    assert!(text.contains("done"), "new output reaches the reader: {text:?}");
}

// ---------------------------------------------------------------------------------------------------------------
// input for a terminal that is not ready

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn what_the_user_types_before_the_program_starts_reaches_it_in_order(cx: &mut TestAppContext) {
    let (mut f, launch) = not_ready(cx, RECORD);
    f.cx.write_to_clipboard(ClipboardItem::new_string("PASTE".into()));
    f.type_keys("l s ctrl-a");
    f.view.update_in(f.cx, |view, window, cx| {
        view.replace_text_in_range(None, "+ime+", window, cx);
    });
    f.type_keys("b ctrl-shift-v c");
    f.launch(launch);
    assert_eq!(f.got("z"), "ls\u{1}+ime+bPASTEcz");
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_key_that_waited_for_the_program_goes_up_for_it_one_time(cx: &mut TestAppContext) {
    let (mut f, launch) = not_ready(cx, "stty -echo -icanon; printf '\\033[>11uready\\r\\n'; exec cat -v");
    f.type_keys("b");
    let held = keystroke("a");
    f.cx.update(|window, cx| window.dispatch_keystroke(held.clone(), cx));
    f.launch(launch);
    f.wait_painted("ready");
    f.cx.simulate_event(gpui_kit::KeyUpEvent { keystroke: held });
    f.wait_painted("97;1:3u");
    // a key that did not go up goes up as the keyboard leaves
    f.cx.update(Window::blur);
    f.cx.run_until_parked();
    f.focus();
    f.type_keys("c");
    f.wait_painted("99;1:3u");
    let painted = f.painted();
    let after: Vec<_> = painted.split("97;1:3u").skip(1).collect();
    assert!(
        after.len() == 1 && !after[0].contains("98;"),
        "a goes up one time, and b did before: {painted}"
    );
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_terminal_that_loses_the_keyboard_before_its_program_starts_drops_the_input(cx: &mut TestAppContext) {
    for window_left in [false, true] {
        let mut cx = cx.clone();
        let (mut f, launch) = not_ready(&mut cx, RECORD);
        f.type_keys("l s");
        if window_left {
            f.cx.deactivate_window();
            f.activate();
        } else {
            f.cx.update(Window::blur);
            f.cx.run_until_parked();
            f.focus();
        }
        f.launch(launch);
        assert_eq!(f.got("z"), "z", "the window left: {window_left}");
    }
}

/// The program can start between the event that moves the focus and the frame that tells the terminal.
#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_program_that_starts_as_the_focus_moves_gets_no_input(cx: &mut TestAppContext) {
    let (mut f, launch) = not_ready(cx, RECORD);
    f.type_keys("l s");
    f.cx.hold_frames(true);
    f.cx.update(Window::blur);
    f.launch(launch);
    f.cx.run_until_parked();
    f.cx.hold_frames(false);
    f.focus();
    assert_eq!(f.got("z"), "z");
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn input_past_the_limits_is_dropped_whole(cx: &mut TestAppContext) {
    for too_many in [true, false] {
        let mut cx = cx.clone();
        let (mut f, launch) = not_ready(&mut cx, RECORD);
        f.type_keys("l s");
        if too_many {
            for _ in 0..super::keyboard::EARLY_INPUTS {
                f.view.update_in(f.cx, |view, window, cx| {
                    view.replace_text_in_range(None, "x", window, cx);
                });
            }
        } else {
            f.cx.executor().advance_clock(super::keyboard::EARLY_WAIT);
        }
        f.type_keys("w");
        f.launch(launch);
        f.wait_painted("ready");
        assert_eq!(f.got("z"), "z", "too many: {too_many}");
    }
}

#[gpui_kit::test]
fn input_for_a_program_that_cannot_start_goes_nowhere(cx: &mut TestAppContext) {
    let (mut f, _) = not_ready(cx, "");
    f.type_keys("l s");
    f.launch(Box::new(|_| Err(ngterm_term::PaneError::Closed)));
    f.settle(|f| {
        f.events
            .borrow()
            .iter()
            .any(|event| matches!(event, TerminalEvent::SpawnFailed(_)))
    });
    f.cx.run_until_parked();
    let taken = f.view.update_in(f.cx, |view, window, cx| {
        let stroke = KeyStroke::new(&keystroke("z"), &Source::Keystroke, false);
        view.key_down(&stroke, window, cx)
    });
    assert!(!taken, "the window has the keys of a terminal that waits for nothing");
}

/// A cover offers any key, thus a chord that moves the focus asks too, and so does the text of an input method.
#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_chord_and_composed_text_ask_for_the_lead_and_are_no_input(cx: &mut TestAppContext) {
    use ngterm_core::split_focus::SplitPlace;

    for by_text in [false, true] {
        let mut cx = cx.clone();
        let mut f = fixture(&mut cx, RECORD, config(""));
        f.activate();
        f.focus();
        let shared = f.view.read_with(f.cx, |view, _| Rc::clone(view.shared()));
        shared.set_split_place(Some(SplitPlace {
            axis: ngterm_core::model::SplitAxis::LeftRight,
            second: true,
        }));
        let asks = Rc::new(std::cell::Cell::new(0));
        let (counted, asking) = (Rc::clone(&asks), Rc::downgrade(&shared));
        shared.set_lead_covered(true);
        shared.hold_keys(Some(KeyHold::every_key(move || {
            counted.set(counted.get() + 1);
            asking.upgrade().unwrap().set_lead_asked(true);
        })));
        if by_text {
            f.view.update_in(f.cx, |view, window, cx| {
                view.replace_text_in_range(None, "ime", window, cx);
            });
        } else {
            f.type_keys("ctrl-alt-left");
        }
        assert_eq!(asks.get(), 1, "by text: {by_text}");
        let moved = f
            .events
            .borrow()
            .iter()
            .any(|event| matches!(event, TerminalEvent::GotoSplit(_)));
        assert!(!moved);
        f.type_keys("b");
        shared.hold_keys(None);
        shared.set_lead_covered(false);
        assert_eq!(f.got("z"), "bz", "by text: {by_text}");
    }
}

/// Input that waited can move the focus as new input does, and the next key can come before the loop runs.
#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn input_that_waited_runs_the_queued_tasks_at_its_end(cx: &mut TestAppContext) {
    let mut f = fixture(cx, RECORD, config(""));
    f.activate();
    f.focus();
    let main_loop = crate::main_loop::GpuiMainLoop::new(f.cx.executor());
    let count = f.cx.new(|_| 0);
    f.cx.update(|_, cx| crate::main_loop::drive(main_loop.tasks(), count.clone(), |_, _| {}, cx).detach());
    let shared = f.view.read_with(f.cx, |view, _| Rc::clone(view.shared()));
    shared.set_lead_covered(true);
    shared.set_lead_asked(true);
    f.type_keys("a");
    let counts = ngterm_host::MainLoop::post(&main_loop, Box::new(|count: &mut i32| *count += 1));
    assert!(counts.is_ok());
    shared.set_lead_covered(false);
    f.terminal.update(f.cx, |_, cx| cx.notify());
    assert_eq!(count.read_with(f.cx, |count, _| *count), 1);
}

/// A program that ended at once holds its exit, and the text that waited is no answer to "Press any key to close".
#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn input_that_waited_closes_no_held_exit(cx: &mut TestAppContext) {
    let (mut f, launch) = not_ready(cx, RECORD);
    f.type_keys("l s");
    let shared = f.view.read_with(f.cx, |view, _| Rc::clone(view.shared()));
    let closed = Rc::new(std::cell::Cell::new(0));
    let counted = Rc::clone(&closed);
    shared.hold_keys(Some(KeyHold::input_key(move || counted.set(counted.get() + 1))));
    f.launch(launch);
    f.wait_painted("ready");
    assert_eq!(closed.get(), 0);
    f.type_keys("x");
    assert_eq!(closed.get(), 1, "a new key closes it");
}

/// The next key belongs to the other pane, thus the focus does not wait for the program.
#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_goto_split_acts_before_the_program_starts(cx: &mut TestAppContext) {
    use ngterm_core::ghostty_config::binds::SplitFocus;
    use ngterm_core::split_focus::SplitPlace;

    let (mut f, launch) = not_ready_with(cx, RECORD, config("keybind = ctrl+a>h=goto_split:left"));
    let moves = |f: &Fixture<'_>| {
        let events = f.events.borrow();
        let moves = events
            .iter()
            .filter(|event| matches!(event, TerminalEvent::GotoSplit(SplitFocus::Left)));
        moves.count()
    };
    f.view.read_with(f.cx, |view, _| {
        view.shared().set_split_place(Some(SplitPlace {
            axis: ngterm_core::model::SplitAxis::LeftRight,
            second: true,
        }));
    });
    f.type_keys("ctrl-alt-left");
    assert_eq!(moves(&f), 1, "at the press");
    f.type_keys("x ctrl-a h l s");
    f.launch(launch);
    f.settle(|f| moves(f) == 2);
    let got = f.got("z");
    assert!(
        got.ends_with("xz"),
        "the text after a sequence is for the other pane: {got:?}"
    );
}

/// The text after a start of a search is for the find bar. An Escape ends no search here, and the program gets the rest.
#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn input_that_waited_ends_at_the_start_of_a_search_and_not_at_an_escape(cx: &mut TestAppContext) {
    let binds = "keybind = ctrl+b=start_search\nkeybind = performable:escape=end_search";
    let (mut f, launch) = not_ready_with(cx, RECORD, config(binds));
    f.type_keys("x escape y ctrl-b l s");
    f.launch(launch);
    f.settle(|f| f.events.borrow().contains(&TerminalEvent::StartSearch(String::new())));
    assert_eq!(f.got("z"), "x\u{1b}yz");
}

/// A key that waited follows the rules of a new key: the question takes it and its repeats.
#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn input_that_waited_gives_a_held_question_back(cx: &mut TestAppContext) {
    use ngterm_core::ghostty_config::binds::KeyAction;

    for (by_text, expected) in [(false, "z"), (true, "imez")] {
        let mut cx = cx.clone();
        let (mut f, launch) = not_ready(&mut cx, RECORD);
        let shared = f.view.read_with(f.cx, |view, _| Rc::clone(view.shared()));
        let handed_back = Rc::default();
        let hold = holder(&shared, &handed_back);
        f.view.update_in(f.cx, |view, window, cx| {
            if by_text {
                view.replace_text_in_range(None, "ime", window, cx);
                return;
            }
            let mut stroke = KeyStroke::new(&keystroke("e"), &Source::Keystroke, false);
            view.key_down(&stroke, window, cx);
            stroke.action = KeyAction::Repeat;
            view.key_down(&stroke, window, cx);
            view.key_down(&stroke, window, cx);
        });
        hold();
        f.launch(launch);
        f.settle(|_| handed_back.get() == 1);
        assert_eq!(f.got("z"), expected, "by text: {by_text}");
    }
}
