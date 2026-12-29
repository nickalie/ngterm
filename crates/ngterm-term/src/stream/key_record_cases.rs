//! A viewer's keys to a Windows origin whose attach client reads key records.
use super::*;
use crate::{ClipboardLocation, KeyInput, PasteSource, Win32Key};
use ngterm_core::attach_bridge::{Envelope, Message, VERSION, keys::frames, text::TextChannel};
use ngterm_core::ghostty_config::binds::{KeyAction, Mods, PhysicalKey};
use ngterm_session::attach_tty::{
    input::{Answer, InputParser, Token},
    owner::{Effects, Relay},
};

const NONCE: &str = "connection";

fn envelope(nonce: &str, message: Message) -> Vec<u8> {
    Envelope {
        version: VERSION,
        nonce: nonce.into(),
        message,
    }
    .encode()
}

/// A viewer of a Windows origin; `native`: the viewer runs on Windows.
fn viewer(native: bool) -> Fixture {
    stream(PaneConfig {
        attach_bridge: Some(NONCE.into()),
        legacy_keys: true,
        win32_input: false,
        native_win32_keys: native,
        ..PaneConfig::new(SIZE)
    })
}

impl Fixture {
    /// Delivers `output`; the terminal has all of it when this returns.
    fn takes(&self, output: &[u8]) {
        self.feed.deliver(output);
        self.feed.deliver(b"\x1b[5n");
        self.sent_until(b"\x1b[0n");
    }

    fn announces(&self, on: bool) {
        self.takes(&envelope(NONCE, Message::KeyRecords(on)));
    }

    /// What `keys` send.
    fn types(&self, keys: &[KeyInput<'_>]) -> Vec<u8> {
        for key in keys {
            self.pane.key(key).unwrap();
        }
        self.pane.send(b"<end>").unwrap();
        let mut sent = self.sent_until(b"<end>");
        sent.truncate(sent.len() - b"<end>".len());
        sent
    }
}

fn press<'a>(name: &str, mods: Mods, text: &'a str) -> KeyInput<'a> {
    KeyInput::press(PhysicalKey::new(name).unwrap(), mods, text)
}

fn release(key: KeyInput<'_>) -> KeyInput<'_> {
    KeyInput {
        action: KeyAction::Release,
        ..key
    }
}

#[track_caller]
fn assert_sent(sent: &[u8], want: &[u8]) {
    assert_eq!(String::from_utf8_lossy(sent), String::from_utf8_lossy(want));
}

/// `records` as a viewer sends them.
fn framed(records: &[u8]) -> Vec<u8> {
    frames(&TextChannel::new(NONCE), records).expect("key records")
}

#[test]
fn a_viewer_without_native_keys_sends_the_records_that_the_key_and_its_text_give() {
    let viewer = viewer(false);
    let (escape, backtab) = (press("escape", Mods::empty(), ""), press("tab", Mods::SHIFT, ""));
    let keys = [
        escape,
        release(escape),
        backtab,
        press("key_c", Mods::CTRL, "c"),
        press("arrow_up", Mods::empty(), ""),
    ];
    viewer.takes(&envelope(NONCE, Message::Hello));
    let legacy = b"\x1b\x1b[Z\x03\x1b[A";
    assert_sent(&viewer.types(&keys), legacy);

    viewer.announces(true);
    assert_sent(
        &viewer.types(&keys),
        &framed(b"\x1b[27;1;27;1;0;1_\x1b[27;1;27;0;0;1_\x1b[9;15;9;1;16;1_\x1b[67;46;3;1;8;1_\x1b[38;72;0;1;256;1_"),
    );
    // text that no key typed
    viewer.pane.type_text("héllo").unwrap();
    assert_sent(&viewer.types(&[]), "héllo".as_bytes());

    viewer.announces(false);
    assert_sent(&viewer.types(&keys), legacy);
}

/// A key held with Option as a macOS desktop gives it: Option counts as used up for each key.
fn option<'a>(name: &str, mods: Mods, text: &'a str) -> KeyInput<'a> {
    KeyInput {
        consumed: Mods::ALT,
        unshifted: None,
        ..press(name, mods | Mods::ALT, text)
    }
}

#[test]
fn alt_with_a_key_that_types_no_character_with_it_goes_as_alt() {
    let viewer = viewer(false);
    viewer.takes(&envelope(NONCE, Message::Hello));
    viewer.announces(true);
    let enter = "13;28;13;1;2;1_\x1b[13;28;0;0;2;1_";
    let left = "37;75;0;1;258;1_\x1b[37;75;0;0;258;1_";
    let backspace = "8;14;8;1;2;1_\x1b[8;14;0;0;2;1_";
    for (key, records) in [
        (press("key_v", Mods::ALT, "v"), "86;47;118;1;2;1_\x1b[86;47;0;0;2;1_"),
        (press("enter", Mods::ALT, ""), enter),
        (option("enter", Mods::empty(), "\r"), enter),
        (press("arrow_left", Mods::ALT, ""), left),
        (option("arrow_left", Mods::empty(), "\u{f702}"), left),
        (press("backspace", Mods::ALT, ""), backspace),
        (option("backspace", Mods::empty(), "\x7f"), backspace),
    ] {
        let sent = viewer.types(&[key, release(key)]);
        assert_sent(&sent, &framed(format!("\x1b[{records}").as_bytes()));
    }
}

/// `AltGr` of an Android keyboard and an Option of a Mac both come as Alt that the character used up.
#[test]
fn a_character_that_alt_made_goes_as_alt_gr_unless_option_is_alt() {
    let viewer = viewer(false);
    viewer.takes(&envelope(NONCE, Message::Hello));
    viewer.announces(true);
    let made_by_alt = |name, unshifted, text| KeyInput {
        unshifted: Some(unshifted),
        ..option(name, Mods::empty(), text)
    };
    for (key, records) in [
        (made_by_alt("key_q", 'q', "@"), "81;16;64;1;9;1_\x1b[81;16;0;0;9;1_"),
        (made_by_alt("digit_7", '7', "{"), "55;8;123;1;9;1_\x1b[55;8;0;0;9;1_"),
        (made_by_alt("key_v", 'v', "√"), "86;47;8730;1;9;1_\x1b[86;47;0;0;9;1_"),
    ] {
        let sent = viewer.types(&[key, release(key)]);
        assert_sent(&sent, &framed(format!("\x1b[{records}").as_bytes()));
    }
    let as_alt = KeyInput {
        macos_option_as_alt: true,
        ..press("key_v", Mods::ALT, "v")
    };
    assert_sent(&viewer.types(&[as_alt]), &framed(b"\x1b[86;47;118;1;2;1_"));
}

#[test]
fn a_viewer_on_windows_sends_the_key_that_windows_reported_and_other_input_as_bytes() {
    let viewer = viewer(true);
    viewer.takes(&envelope(NONCE, Message::Hello));
    viewer.announces(true);
    // Y of a German keyboard, at the place of Z on a US one
    let y = KeyInput {
        win32: Some(Win32Key {
            virtual_key: 0x59,
            scan_code: 0x2C,
            extended: false,
            character: Some(u16::from(b'y')),
        }),
        ..press("key_z", Mods::empty(), "y")
    };
    assert_sent(
        &viewer.types(&[y, release(y)]),
        &framed(b"\x1b[89;44;121;1;0;1_\x1b[89;44;121;0;0;1_"),
    );
    assert_sent(&viewer.types(&[press("enter", Mods::empty(), "")]), b"\r");
}

#[test]
fn a_key_that_its_record_would_lose_keeps_its_legacy_bytes_for_an_origin_too() {
    let viewer = viewer(false);
    viewer.takes(&envelope(NONCE, Message::Hello));
    let legacy: Vec<_> = [
        press("escape", Mods::ALT, ""),
        press("enter", Mods::SHIFT, ""),
        press("f3", Mods::CTRL, ""),
        press("f13", Mods::empty(), ""),
        option("escape", Mods::empty(), "\x1b"),
        option("numpad_1", Mods::empty(), "1"),
        option("digit_1", Mods::CTRL, "¡"),
        // Command with a key that no binding takes
        press("key_b", Mods::SUPER, "b"),
    ]
    .iter()
    .flat_map(|key| [*key, release(*key)])
    .collect();
    let before = viewer.types(&legacy);
    assert!(before.starts_with(b"\x1b\x1b"), "{before:?}");
    viewer.announces(true);
    assert_sent(&viewer.types(&legacy), &before);
}

#[test]
fn a_release_goes_only_for_a_key_that_the_program_holds() {
    let viewer = viewer(false);
    viewer.takes(&envelope(NONCE, Message::Hello));
    let a = press("key_a", Mods::empty(), "a");
    assert_sent(&viewer.types(&[a]), b"a");
    viewer.announces(true);
    assert_sent(&viewer.types(&[release(a)]), b"");
    assert!(!viewer.pane.holds_key(&a));
    assert_sent(&viewer.types(&[a]), &framed(b"\x1b[65;30;97;1;0;1_"));
    assert!(viewer.pane.holds_key(&a));
    assert!(viewer.pane.records_same_key(&a, &release(a)));
    assert!(!viewer.pane.records_same_key(&a, &press("key_b", Mods::empty(), "b")));
    assert_sent(&viewer.types(&[release(a)]), &framed(b"\x1b[65;30;97;0;0;1_"));
    assert!(!viewer.pane.holds_key(&a));
}

#[test]
fn only_the_bridges_connection_asks_for_records_and_a_new_hello_keeps_them() {
    let viewer = viewer(false);
    let escape = [press("escape", Mods::empty(), "")];
    // before the Hello, and from another connection
    viewer.announces(true);
    assert_sent(&viewer.types(&escape), b"\x1b");
    viewer.takes(&envelope(NONCE, Message::Hello));
    viewer.takes(&envelope("forged", Message::KeyRecords(true)));
    assert_sent(&viewer.types(&escape), b"\x1b");
    viewer.announces(true);
    assert_sent(&viewer.types(&escape), &framed(b"\x1b[27;1;27;1;0;1_"));
    // the attach client reattached to its session
    viewer.takes(&envelope(NONCE, Message::Hello));
    assert_sent(&viewer.types(&escape), &framed(b"\x1b[27;1;27;1;0;1_"));
}

#[test]
fn a_program_that_sets_mode_9001_itself_gets_no_records_from_a_viewer() {
    // the overlay of a job on a Windows origin: ssh runs the job, and no attach client reads a record
    let overlay = stream(PaneConfig {
        legacy_keys: true,
        win32_input: false,
        native_win32_keys: false,
        ..PaneConfig::new(SIZE)
    });
    overlay.takes(b"\x1b[?9001h");
    overlay.takes(&envelope(NONCE, Message::Hello));
    overlay.takes(&envelope(NONCE, Message::KeyRecords(true)));
    assert_sent(&overlay.types(&[press("tab", Mods::SHIFT, "")]), b"\x1b[Z");
}

/// The attach client's relay, on Windows or not, after it wrote `output` of the session's console host.
fn relay_writes(windows: bool, output: &[u8]) -> Vec<u8> {
    let mut relay = Relay::new(None, ngterm_session::protocol::GridSize { cols: 20, rows: 4 }, None);
    relay.enable_bridge(Some(NONCE.into()));
    relay.read_key_records(windows);
    let mut fx = Effects::default();
    relay.start(false, Instant::now(), &mut fx);
    relay.output(output, &mut fx);
    relay.snapshot_end(Instant::now(), &mut fx);
    fx.stdout
}

#[test]
fn a_key_held_over_a_reattach_gets_its_release_before_the_snapshot_came() {
    let viewer = viewer(false);
    let mut relay = Relay::new(None, ngterm_session::protocol::GridSize { cols: 20, rows: 4 }, None);
    relay.enable_bridge(Some(NONCE.into()));
    relay.read_key_records(true);
    let mut fx = Effects::default();
    relay.output(b"\x1b[?9001hprompt", &mut fx);
    relay.snapshot_end(Instant::now(), &mut fx);
    viewer.takes(&fx.stdout);
    let a = press("key_a", Mods::empty(), "a");
    assert_sent(&viewer.types(&[a]), &framed(b"\x1b[65;30;97;1;0;1_"));

    relay.reattached();
    relay.snapshot_begin();
    let mut fx = Effects::default();
    relay.output(ngterm_session::server::snapshot::RESYNC_RESET, &mut fx);
    viewer.takes(&fx.stdout);
    assert_sent(&viewer.types(&[release(a)]), &framed(b"\x1b[65;30;97;0;0;1_"));
}

#[test]
fn a_viewers_record_is_told_as_sent_only_where_the_key_types() {
    let viewer = viewer(false);
    viewer.takes(&envelope(NONCE, Message::Hello));
    viewer.announces(true);
    for name in [
        "shift_left",
        "caps_lock",
        "num_lock",
        "scroll_lock",
        "print_screen",
        "convert",
    ] {
        let key = press(name, Mods::empty(), "");
        assert_eq!(viewer.pane.key(&key), Ok(false), "{name}");
        assert!(viewer.pane.holds_key(&key), "{name} went as a record");
    }
    for key in [
        press("key_a", Mods::empty(), "a"),
        press("key_c", Mods::CTRL, "c"),
        press("enter", Mods::empty(), ""),
        press("arrow_up", Mods::empty(), ""),
    ] {
        let repeat = KeyInput {
            action: KeyAction::Repeat,
            ..key
        };
        let told = [key, repeat, release(key)].map(|key| viewer.pane.key(&key));
        assert_eq!(told, [Ok(true), Ok(true), Ok(false)], "{key:?}");
    }
}

#[test]
fn keys_a_paste_and_text_keep_their_order_from_the_viewer_to_the_session() {
    let viewer = viewer(false);
    viewer.takes(&relay_writes(true, b"\x1b[?9001h\x1b[?2004hprompt"));
    let (a, b) = (press("key_a", Mods::empty(), "a"), press("key_b", Mods::empty(), "b"));
    let mut sent = viewer.types(&[a, release(a)]);
    viewer.pane.send(b"text").unwrap();
    sent.extend(viewer.types(&[b]));
    let mut parser = InputParser::new(false);
    parser.read_text_frames(Some(TextChannel::new(NONCE)));
    let mut tokens = parser.feed(&sent);
    viewer
        .pane
        .paste("pasted", PasteSource::Clipboard, ClipboardLocation::Standard, true)
        .unwrap();
    tokens.extend(parser.feed(&viewer.types(&[release(b)])));
    let input: Vec<u8> = tokens
        .into_iter()
        .flat_map(|token| match token {
            Token::Input(bytes) => bytes,
            Token::Answer(Answer::Bridge(Envelope {
                message: Message::Paste(paste),
                ..
            })) => [b"<", paste.contents[0].data.as_slice(), b">"].concat(),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_sent(
        &input,
        b"\x1b[65;30;97;1;0;1_\x1b[65;30;97;0;0;1_text\x1b[66;48;98;1;0;1_\
          <pasted>\x1b[66;48;98;0;0;1_",
    );
}

#[test]
fn a_viewer_sends_records_only_when_the_client_of_a_windows_origin_asked() {
    let escape = [press("escape", Mods::empty(), "")];
    for (windows, output, records) in [
        (true, b"\x1b[?9001hprompt".as_slice(), true),
        (true, b"prompt", false),
        (true, b"\x1b[?9001hprompt\x1b[?9001l", false),
        (false, b"\x1b[?9001hprompt", false),
    ] {
        let viewer = viewer(false);
        viewer.takes(&relay_writes(windows, output));
        let sent = viewer.types(&escape);
        assert_eq!(sent != b"\x1b", records, "{windows} {output:?}: {sent:?}");
    }
}
