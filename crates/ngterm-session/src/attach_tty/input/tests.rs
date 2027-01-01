use super::*;
use ngterm_core::attach_bridge::keys::frames;

fn input(bytes: &[u8]) -> Token {
    Token::Input(bytes.to_vec())
}

fn answer(answer: Answer) -> Token {
    Token::Answer(answer)
}

#[test]
fn keys_pass_and_answers_are_picked_out() {
    let mut parser = InputParser::new(true);
    let tokens = parser.feed(
        b"ls\x1b[A\x1b]11;rgb:1111/2222/3333\x1b\\\x1bOP\x1b[?62;22c\x1bx\x1b[?997;1n\x1b[6;20;10t\x1b[4;600;800t\r",
    );
    assert_eq!(
        tokens,
        [
            input(b"ls\x1b[A"),
            answer(Answer::Dynamic {
                which: Dynamic::Background,
                color: Some(Rgb {
                    r: 0x11,
                    g: 0x22,
                    b: 0x33
                })
            }),
            input(b"\x1bOP"),
            answer(Answer::PrimaryAttributes),
            input(b"\x1bx"),
            answer(Answer::ColorScheme(ColorScheme::Dark)),
            answer(Answer::CellSize { width: 10, height: 20 }),
            input(b"\r"),
        ]
    );
}

#[test]
fn other_answers_and_reports_are_dropped() {
    let mut parser = InputParser::new(true);
    let tokens = parser.feed(
        b"a\x1b[>1;10;0c\x1b[0n\x1b[?2026;2$y\x1b[?1u\x1b[48;24;80;480;800t\x1bP>|ghostty\x1b\\\x1b_Xother\x1b\\b",
    );
    assert_eq!(tokens, [input(b"ab")]);
}

#[test]
fn the_blink_of_the_cursor_is_read_and_a_mode_no_terminal_knows_is_dropped() {
    let mut parser = InputParser::new(true);
    assert_eq!(
        parser.feed(b"\x1b[?12;1$y\x1b[?12;2$y\x1b[?12;0$y\x1b[12;1$y"),
        [answer(Answer::CursorBlink(true)), answer(Answer::CursorBlink(false))]
    );
}

#[test]
fn a_cpr_shaped_key_is_a_key() {
    let mut parser = InputParser::new(true);
    assert_eq!(parser.feed(b"\x1b[1;5R"), [input(b"\x1b[1;5R")]);
}

#[test]
fn palette_clipboard_and_kitty_answers_are_read() {
    let mut parser = InputParser::new(true);
    let tokens = parser.feed(b"\x1b]4;1;rgb:ff/00/00\x07\x1b]52;c;aGVsbG8=\x1b\\\x1b]52;c;!!\x07\x1b_Gi=31;OK\x1b\\");
    assert_eq!(
        tokens,
        [
            answer(Answer::Palette {
                index: 1,
                color: Some(Rgb { r: 0xff, g: 0, b: 0 })
            }),
            answer(Answer::Clipboard(Some(b"hello".to_vec()))),
            answer(Answer::Clipboard(None)),
            answer(Answer::Kitty(b"\x1b_Gi=31;OK\x1b\\".to_vec())),
        ]
    );
}

#[test]
fn an_answer_cut_across_reads_is_held_for_the_next() {
    let whole: &[u8] = b"x\x1b]10;rgb:ffff/0000/8080\x1b\\y";
    for cut in 1..whole.len() {
        let mut parser = InputParser::new(true);
        let mut tokens = parser.feed(&whole[..cut]);
        tokens.extend(parser.feed(&whole[cut..]));
        assert!(!parser.holding());
        let mut merged = Vec::new();
        for token in tokens {
            match token {
                Token::Input(bytes) => push_input(&mut merged, &bytes),
                other => merged.push(other),
            }
        }
        assert_eq!(
            merged,
            [
                input(b"x"),
                answer(Answer::Dynamic {
                    which: Dynamic::Foreground,
                    color: Some(Rgb { r: 0xff, g: 0, b: 0x80 })
                }),
                input(b"y"),
            ],
            "cut at {cut}"
        );
    }
}

#[test]
fn a_lone_escape_waits_for_the_quiet_then_is_a_key() {
    let mut parser = InputParser::new(true);
    assert!(parser.feed(b"\x1b").is_empty());
    assert!(parser.holding());
    assert_eq!(parser.flush(true), [input(b"\x1b")]);
    assert!(!parser.holding());
}

#[test]
fn a_cut_sequence_is_taken_as_typed_once_flushed() {
    let mut parser = InputParser::new(true);
    assert_eq!(parser.feed(b"a\x1b]"), [input(b"a")]);
    assert_eq!(parser.held(), Some(Held::Key), "Alt+]");
    assert_eq!(parser.flush(true), [input(b"\x1b]")]);
    assert_eq!(parser.feed(b"b"), [input(b"b")]);
    assert_eq!(parser.feed(b"\x1b[1;5"), []);
    assert_eq!(parser.held(), Some(Held::Csi));
    assert_eq!(parser.flush(true), [input(b"\x1b[1;5")]);
    // Escape, `P` and `x` in one read (vim, or keys a slow link bunched): no answer starts so
    assert_eq!(parser.feed(b"\x1bPx"), []);
    assert_eq!(parser.held(), Some(Held::Typed));
    assert_eq!(parser.flush(true), [input(b"\x1bPx")]);
}

#[test]
fn alt_open_bracket_and_n_or_t_are_keys() {
    let mut parser = InputParser::new(true);
    for keys in [b"\x1b[n".as_slice(), b"\x1b[t"] {
        assert_eq!(parser.feed(keys), [input(keys)]);
    }
    assert_eq!(parser.feed(b"\x1b[5n\x1b[48;1;2t"), []);
}

#[test]
fn a_cut_answer_waits_longer_and_is_dropped_while_one_is_due() {
    for cut in [
        b"\x1b]52;c;aGVs".as_slice(),
        b"\x1b]4;17;rgb:",
        b"\x1b[?62;2",
        b"\x1b_Gi=1;O",
        b"\x1b_777;ngterm-at",
        b"\x1bP>|gh",
    ] {
        let mut parser = InputParser::new(true);
        assert_eq!(parser.feed(cut), []);
        let held = if cut[1] == b'[' { Held::Report } else { Held::Answer };
        assert_eq!(parser.held(), Some(held), "{:?}", String::from_utf8_lossy(cut));
        assert_eq!(parser.flush(true), [], "{:?}", String::from_utf8_lossy(cut));
        assert!(!parser.holding());
        // with no answer due it was typed: Escape or an Alt chord, then more keys
        let mut parser = InputParser::new(true);
        assert_eq!(parser.feed(cut), []);
        assert_eq!(parser.flush(false), [input(cut)], "{:?}", String::from_utf8_lossy(cut));
        assert!(!parser.holding());
    }
    // held until its end comes, the answer is read whole
    let mut parser = InputParser::new(true);
    assert_eq!(parser.feed(b"\x1b]52;c;aGVs"), []);
    assert_eq!(
        parser.feed(b"bG8=\x1b\\x"),
        [answer(Answer::Clipboard(Some(b"hello".to_vec()))), input(b"x")]
    );
}

#[test]
fn a_clipboard_answer_keeps_its_framing_wherever_it_is_cut_while_one_is_due() {
    for whole in [b"x\x1b]52;c;aGVsbG8=\x1b\\y".as_slice(), b"x\x1b]52;c;aGVsbG8=\x07y"] {
        for cut in 1..whole.len() {
            let mut parser = InputParser::new(true);
            parser.set_clipboard_due(true);
            let mut tokens = parser.feed(&whole[..cut]);
            // quiet with no answer due (the read's time ran out): past its header, nothing of it is given up
            if cut > 4 {
                assert_eq!(parser.held(), None, "cut at {cut}");
                tokens.extend(parser.flush(false));
            }
            tokens.extend(parser.feed(&whole[cut..]));
            assert!(!parser.holding(), "cut at {cut}");
            assert_eq!(
                tokens,
                [
                    input(b"x"),
                    answer(Answer::Clipboard(Some(b"hello".to_vec()))),
                    input(b"y")
                ],
                "cut at {cut}"
            );
        }
    }
    // a malformed one is still the read's answer, with no clipboard
    let mut parser = InputParser::new(true);
    parser.set_clipboard_due(true);
    assert_eq!(parser.feed(b"\x1b]52;!!\x07"), [answer(Answer::Clipboard(None))]);
    // OSC 520 is no clipboard answer
    assert_eq!(parser.feed(b"\x1b]520;x\x07"), []);
    // a control ends the framing, the framed bytes dropped, the control read on its own
    assert_eq!(parser.feed(b"\x1b]52;c;aGVs"), []);
    assert_eq!(parser.feed(b"\x1b"), []);
    assert_eq!(parser.held(), None);
    assert_eq!(parser.feed(b"OPz\r"), [input(b"\x1bOPz\r")]);
    assert_eq!(parser.feed(b"\x1b]52;c;aGVs\x1c"), [Token::Detach]);
}

#[test]
fn a_bridge_envelope_is_read_as_an_osc_or_an_apc_wherever_it_is_cut() {
    use ngterm_core::attach_bridge::{Envelope, Message, VERSION};
    let envelope = Envelope {
        version: VERSION,
        nonce: "connection".into(),
        message: Message::Hello,
    };
    for framed in [envelope.encode(), envelope.encode_apc()] {
        let whole = [b"x".as_slice(), &framed, b"y"].concat();
        for cut in 1..whole.len() {
            let mut parser = InputParser::new(true);
            let mut tokens = parser.feed(&whole[..cut]);
            tokens.extend(parser.feed(&whole[cut..]));
            assert!(!parser.holding(), "cut at {cut}");
            assert_eq!(
                tokens,
                [input(b"x"), answer(Answer::Bridge(envelope.clone())), input(b"y")],
                "cut at {cut}"
            );
        }
    }
    // another APC is still dropped, a Kitty graphics answer still read
    let mut parser = InputParser::new(true);
    assert_eq!(parser.feed(b"\x1b_778;ngterm-attach;e30=\x1b\\z"), [input(b"z")]);
    assert_eq!(
        parser.feed(b"\x1b_Gi=1;OK\x1b\\"),
        [answer(Answer::Kitty(b"\x1b_Gi=1;OK\x1b\\".to_vec()))]
    );
}

#[test]
fn a_cut_paste_end_is_held_until_the_rest_comes() {
    let mut parser = InputParser::new(true);
    assert_eq!(parser.feed(b"\x1b[200~abc\x1b[20"), [input(b"\x1b[200~abc")]);
    assert!(parser.holding());
    assert_eq!(parser.held(), None, "no escape time inside a paste");
    assert_eq!(parser.flush(true), []);
    assert_eq!(parser.flush(false), []);
    assert_eq!(parser.feed(b"1~\x1c"), [input(b"\x1b[201~"), Token::Detach]);
}

#[test]
fn a_control_ends_what_is_held_as_typed() {
    // readline's M-_ and Enter, Alt+] and Backspace, vim's Escape, P and an arrow: typed at once, no escape time
    for keys in [
        b"\x1b_\r".as_slice(),
        b"\x1b]\x7f",
        b"\x1bPx\x1b[A",
        b"\x1b[?\r",
        b"\x1b[\xc3\xa9",
        b"\x1bXa\x1b\x1bb",
        b"\x1bO\r",
        // Ctrl+Alt+\ in one read: a key, no detach
        b"\x1b\x1c",
    ] {
        let mut parser = InputParser::new(true);
        let mut tokens = parser.feed(keys);
        tokens.extend(parser.flush(true));
        assert_eq!(tokens, [input(keys)], "{:?}", String::from_utf8_lossy(keys));
    }
    let mut parser = InputParser::new(true);
    assert_eq!(parser.feed(b"\x1b_\r"), [input(b"\x1b_\r")]);
    assert!(!parser.holding());
    // what may be an answer goes on in a later read, and the next key's control ends it: typed, then the key
    let mut parser = InputParser::new(true);
    assert_eq!(parser.feed(b"\x1b]11;x"), []);
    assert_eq!(parser.held(), Some(Held::Answer));
    assert_eq!(parser.feed(b"y\x1b[A"), [input(b"\x1b]11;xy\x1b[A")]);
    assert!(!parser.holding());
    // the detach key after a held fragment detaches, the fragment typed first
    for held in [
        b"\x1b".as_slice(),
        b"\x1bO",
        b"\x1b_Gab",
        b"\x1b]52;c;aGVs",
        b"\x1b[?6",
        b"\x1bP1$",
        b"\x1b]11;x\x1b",
    ] {
        let mut parser = InputParser::new(true);
        assert_eq!(parser.feed(held), []);
        assert_eq!(
            parser.feed(b"\x1c"),
            [input(held), Token::Detach],
            "{:?}",
            String::from_utf8_lossy(held)
        );
    }
    // an ESC that starts an answer after a typed fragment: the fragment is typed, the answer read
    for fragment in [b"\x1b]1".as_slice(), b"\x1bO"] {
        let mut parser = InputParser::new(true);
        assert_eq!(
            parser.feed(&[fragment, b"\x1b[?62c"].concat()),
            [input(fragment), answer(Answer::PrimaryAttributes)]
        );
    }
}

#[test]
fn the_detach_key_after_an_esc_in_a_framed_clipboard_answer_detaches() {
    let mut parser = InputParser::new(true);
    parser.set_clipboard_due(true);
    assert_eq!(parser.feed(b"\x1b]52;c;aGVs\x1b"), []);
    assert_eq!(parser.feed(b"\x1c"), [input(b"\x1b"), Token::Detach]);
    assert!(!parser.holding());
}

#[test]
fn a_paste_passes_whole_with_what_it_holds() {
    let mut parser = InputParser::new(true);
    let paste: &[u8] = b"\x1b[200~\x1c\x1b]11;rgb:0/0/0\x07\x1b[?62c\x1b[201~";
    for cut in 1..paste.len() {
        let mut parser = InputParser::new(true);
        let mut got = Vec::new();
        for token in parser.feed(&paste[..cut]).into_iter().chain(parser.feed(&paste[cut..])) {
            let Token::Input(bytes) = token else {
                panic!("not input: {token:?} (cut at {cut})");
            };
            got.extend(bytes);
        }
        assert_eq!(got, paste, "cut at {cut}");
    }
    assert_eq!(parser.feed(paste), [input(paste)]);
    assert_eq!(parser.feed(b"\x1c"), [Token::Detach]);
}

#[test]
fn the_detach_key_detaches_unless_turned_off() {
    let mut parser = InputParser::new(true);
    assert_eq!(parser.feed(b"\x1cmore"), [Token::Detach]);
    assert_eq!(parser.feed(b"a\x1b[92;5u"), [input(b"a"), Token::Detach]);
    assert_eq!(parser.feed(b"\x1b[92;69:1u"), [Token::Detach]);
    assert_eq!(parser.feed(b"\x1b[27;5;92~"), [Token::Detach]);
    // a release and Ctrl+Shift+\ are no detach; Ctrl+\ inside a read is, after what came before it
    assert_eq!(parser.feed(b"\x1b[92;5:3u"), [input(b"\x1b[92;5:3u")]);
    assert_eq!(parser.feed(b"\x1b[92;6u"), [input(b"\x1b[92;6u")]);
    assert_eq!(parser.feed(b"ab\x1ccd"), [input(b"ab"), Token::Detach]);
    let mut off = InputParser::new(false);
    assert_eq!(off.feed(b"\x1c"), [input(b"\x1c")]);
    assert_eq!(off.feed(b"\x1b[92;5u"), [input(b"\x1b[92;5u")]);
}

#[test]
fn colours_parse_in_every_width() {
    let rgb = |r, g, b| Some(Rgb { r, g, b });
    assert_eq!(parse_color(b"rgb:ffff/8080/0000"), rgb(0xff, 0x80, 0));
    assert_eq!(parse_color(b"rgb:f/8/0"), rgb(0xff, 0x88, 0));
    assert_eq!(parse_color(b"rgb:12/34/56"), rgb(0x12, 0x34, 0x56));
    assert_eq!(parse_color(b"#123456"), rgb(0x12, 0x34, 0x56));
    assert_eq!(parse_color(b"#fff"), rgb(0xff, 0xff, 0xff));
    assert_eq!(parse_color(b"rgb:12/34"), None);
    assert_eq!(parse_color(b"red"), None);
    assert_eq!(parse_color(b"rgb:12345/0/0"), None);
}

fn keys() -> TextChannel {
    TextChannel::new("connection")
}

/// `records` as a viewer sends them.
fn sent(records: &[u8]) -> Vec<u8> {
    frames(&keys(), records).unwrap()
}

/// The parser of a client that asked for key records.
fn key_parser(detach_key: bool) -> InputParser {
    let mut parser = InputParser::new(detach_key);
    parser.read_text_frames(Some(keys()));
    parser
}

const PRESS_A: &[u8] = b"\x1b[65;30;97;1;0;1_";
const RELEASE_A: &[u8] = b"\x1b[65;30;97;0;0;1_";

#[test]
fn a_key_record_reaches_the_program_as_its_sequence_wherever_it_is_cut() {
    let whole = [b"x", sent(PRESS_A).as_slice(), b"y", &sent(RELEASE_A), b"\x1b[A"].concat();
    let expected = [b"x", PRESS_A, b"y", RELEASE_A, b"\x1b[A"].concat();
    for cut in 1..whole.len() {
        let mut parser = key_parser(true);
        let mut tokens = parser.feed(&whole[..cut]);
        // quiet: a cut record waits for its rest and is never typed
        if cut <= whole.len() - b"\x1b[A".len() {
            assert_eq!(parser.held(), None, "cut at {cut}");
            assert_eq!(parser.flush(false), [], "cut at {cut}");
        }
        tokens.extend(parser.feed(&whole[cut..]));
        assert!(!parser.holding(), "cut at {cut}");
        let typed: Vec<u8> = tokens
            .into_iter()
            .flat_map(|token| match token {
                Token::Input(bytes) => bytes,
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(typed, expected, "cut at {cut}");
    }
}

#[test]
fn a_key_record_that_breaks_off_is_not_typed() {
    let record = sent(PRESS_A);
    let cut = &record[..record.len() - 6];
    let mut parser = key_parser(true);
    assert_eq!(parser.feed(cut), []);
    assert!(parser.holding());
    assert_eq!(parser.flush(false), []);
    assert_eq!(parser.feed(b"\x1b[A"), [input(b"\x1b[A")]);
    assert_eq!(parser.feed(&[cut, b"text"].concat()), [input(b"text")]);
    assert_eq!(parser.feed(&[cut, &record].concat()), [input(PRESS_A)]);
    assert_eq!(parser.feed(&[cut, b"\x1c"].concat()), [Token::Detach]);
}

#[test]
fn a_key_record_that_never_ends_is_not_held_whole_and_blocks_nothing() {
    let long = keys().frame(text::Kind::Key, &"7".repeat(10_000));
    let (digits, end) = long.split_at(long.len() - "\u{FDE1}".len());
    let mut parser = key_parser(true);
    for read in digits.chunks(100) {
        assert_eq!(parser.feed(read), []);
        assert!(parser.held.len() < 100, "{} bytes held", parser.held.len());
    }
    assert_eq!(parser.feed(&[end, b"x"].concat()), [input(b"x")]);
}

#[test]
fn text_with_noncharacters_is_no_key_record() {
    let other = frames(&TextChannel::new("another"), PRESS_A).unwrap();
    let pasted = [b"\x1b[200~", other.as_slice(), "\u{FDE0}".as_bytes(), b"\x1b[201~"].concat();
    let mut parser = key_parser(true);
    assert_eq!(parser.feed(&other), [input(&other)]);
    assert_eq!(parser.feed(&pasted), [input(&pasted)]);
    assert_eq!(parser.feed("\u{FDE0}\r".as_bytes()), [input("\u{FDE0}\r".as_bytes())]);
    // it may be the start of a record, so it waits for the next input
    assert_eq!(parser.feed("\u{FDE0}".as_bytes()), []);
    assert_eq!(parser.feed(b"a"), [input("\u{FDE0}a".as_bytes())]);
    // a client that asked for no records: the plain attach, and one on another system
    let mut plain = InputParser::new(true);
    let record = sent(PRESS_A);
    assert_eq!(plain.feed(&record), [input(&record)]);
}

#[test]
fn a_key_record_after_a_paste_that_lost_its_end_still_reaches_the_program() {
    let record = sent(PRESS_A);
    let mut parser = key_parser(true);
    assert_eq!(parser.feed(b"\x1b[200~pasted"), [input(b"\x1b[200~pasted")]);
    let (first, rest) = record.split_at(10);
    assert_eq!(parser.feed(first), []);
    assert_eq!(parser.feed(rest), [input(PRESS_A)]);
    assert_eq!(parser.feed(b"\x1c"), [Token::Detach], "the paste is over");
}

#[test]
fn the_press_of_the_detach_key_detaches_as_a_record_and_its_release_does_not() {
    let press = b"\x1b[220;43;28;1;8;1_";
    let release = b"\x1b[220;43;28;0;8;1_";
    // the right Ctrl, with Caps Lock and Num Lock
    let locked = b"\x1b[220;43;28;1;164;1_";
    for key in [press.as_slice(), locked] {
        let read = [b"x".as_slice(), &sent(key), b"y"].concat();
        assert_eq!(key_parser(true).feed(&read), [input(b"x"), Token::Detach]);
        assert_eq!(key_parser(false).feed(&sent(key)), [input(key)], "no detach key");
    }
    let ctrl_alt = b"\x1b[220;43;28;1;10;1_";
    for key in [release.as_slice(), ctrl_alt] {
        assert_eq!(key_parser(true).feed(&sent(key)), [input(key)]);
    }
}

#[test]
fn a_key_record_after_an_unfinished_sequence_reaches_the_program_wherever_it_is_cut() {
    let record = sent(PRESS_A);
    for typed in ["\x1b", "\x1b[", "\x1bO", "\x1b]", "\x1b[1;2", "\x1b[A", "\x1bx"] {
        let whole = [typed.as_bytes(), &record].concat();
        for cut in typed.len()..=whole.len() {
            let mut parser = key_parser(true);
            let mut tokens = parser.feed(&whole[..cut]);
            if cut > typed.len() {
                assert_eq!(parser.held(), None, "{typed:?} cut at {cut}");
                assert_eq!(parser.flush(true), [], "{typed:?} cut at {cut}");
            }
            tokens.extend(parser.feed(&whole[cut..]));
            let got: Vec<u8> = tokens
                .into_iter()
                .flat_map(|token| match token {
                    Token::Input(bytes) => bytes,
                    other => panic!("{other:?}"),
                })
                .collect();
            assert_eq!(got, [typed.as_bytes(), PRESS_A].concat(), "{typed:?} cut at {cut}");
        }
    }
}

/// What a program gets after the start of an answer that was typed.
const FREED: &[u8] = if cfg!(windows) { b"" } else { b"\0" };

/// What a client of a Windows viewer reads from `whole`, cut at `cut`, after it gave up a lone ESC while each answer is
/// owed: the answers, and what is typed.
fn read_after_escape(whole: &[u8], cut: usize) -> (Vec<Answer>, Vec<u8>) {
    let mut parser = key_parser(true);
    parser.set_owed(Owed {
        fenced: true,
        cell: true,
        scheme: true,
    });
    parser.feed(b"\x1b");
    assert_eq!(parser.flush(false), [input(b"\x1b")]);
    let mut tokens = parser.feed(&whole[..cut]);
    tokens.extend(parser.feed(&whole[cut..]));
    assert!(!parser.holding(), "cut at {cut}");
    let (mut answers, mut typed) = (Vec::new(), Vec::new());
    for token in tokens {
        match token {
            Token::Input(bytes) => typed.extend(bytes),
            Token::Answer(answer) => answers.push(answer),
            Token::Detach => panic!("detached, cut at {cut}"),
        }
    }
    (answers, typed)
}

#[test]
fn a_key_record_behind_the_late_rest_of_an_answer_does_not_type_that_rest() {
    let whole = [b"[6;21;10t".as_slice(), &sent(PRESS_A)].concat();
    let size = Answer::CellSize { width: 10, height: 21 };
    for cut in 0..=whole.len() {
        let (answers, typed) = read_after_escape(&whole, cut);
        assert_eq!(answers, std::slice::from_ref(&size), "cut at {cut}");
        assert_eq!(typed, [FREED, PRESS_A].concat(), "cut at {cut}");
    }
}

#[test]
fn a_key_record_ends_the_rest_of_an_answer_that_lost_its_end() {
    let whole = [b"]11;rgb".as_slice(), &sent(PRESS_A)].concat();
    for cut in 0..=whole.len() {
        let (answers, typed) = read_after_escape(&whole, cut);
        assert_eq!(answers, [], "cut at {cut}");
        assert_eq!(typed, [b"]11;rgb", PRESS_A].concat(), "cut at {cut}");
    }
}

#[test]
fn a_key_record_ends_a_bridge_envelope_that_lost_its_end() {
    let record = sent(PRESS_A);
    let envelope = [ngterm_core::attach_bridge::PREFIX, b"AAAA".as_slice()].concat();
    for cut in 0..=record.len() {
        let mut parser = key_parser(true);
        let mut tokens = parser.feed(&[&envelope, &record[..cut]].concat());
        tokens.extend(parser.feed(&record[cut..]));
        assert_eq!(tokens, [input(PRESS_A)], "cut at {cut}");
    }
}

/// A paste of a viewer that came whole, and the text frames that it can come in: with the JSON, and compressed.
fn pasted(size: usize) -> (Token, [Vec<u8>; 2]) {
    use ngterm_core::attach_bridge::{Message, VERSION};
    use ngterm_core::clipboard_wire::{ClipboardPaste, ClipboardRepresentation};
    let envelope = Envelope {
        version: VERSION,
        nonce: "connection".into(),
        message: Message::Paste(ClipboardPaste {
            bridge: None,
            contents: vec![ClipboardRepresentation {
                mime: "text/plain".into(),
                data: "line \u{1F600}\r\n".bytes().cycle().take(size).collect(),
            }],
            text_source: false,
            selection: "c".into(),
            allow_unsafe: true,
        }),
    };
    let frames = [
        envelope.encode_text(&keys()),
        envelope.encode_compressed(&keys()).unwrap(),
    ];
    (Token::Answer(Answer::Bridge(envelope)), frames)
}

#[test]
fn an_envelope_as_text_is_read_whole_between_keys_wherever_it_is_cut() {
    let (paste, frames) = pasted(20);
    let expected = [input(b"x"), paste, input(&[PRESS_A, b"y"].concat())];
    for frame in frames {
        let whole = [b"x", frame.as_slice(), &sent(PRESS_A), b"y"].concat();
        for cut in 1..=frame.len() {
            let mut parser = key_parser(true);
            let mut tokens = parser.feed(&whole[..cut]);
            assert_eq!(tokens, [input(b"x")], "cut at {cut}");
            assert_eq!(parser.holding(), cut > 1, "cut at {cut}");
            assert_eq!(parser.flush(true), [], "cut at {cut}");
            tokens.extend(parser.feed(&whole[cut..]));
            assert_eq!(tokens, expected, "cut at {cut}");
            assert!(!parser.holding(), "cut at {cut}");
        }
    }
}

#[test]
fn a_large_envelope_in_the_reads_of_a_console_is_one_paste() {
    let (paste, frames) = pasted(200 * 1024);
    for frame in frames {
        for sizes in [&[64][..], &[1, 700, 13, 4096, 2, 255]] {
            let mut parser = key_parser(true);
            let mut tokens = Vec::new();
            let mut rest = frame.as_slice();
            for size in sizes.iter().cycle() {
                let (read, after) = rest.split_at(rest.len().min(*size));
                tokens.extend(parser.feed(read));
                assert!(parser.held.len() < 3, "{} bytes held", parser.held.len());
                rest = after;
                if rest.is_empty() {
                    break;
                }
            }
            assert!(tokens == [paste.clone()], "{} tokens", tokens.len());
        }
    }
}

#[test]
fn an_envelope_that_never_ends_blocks_no_input_and_none_of_it_is_typed() {
    let (paste, frames) = pasted(20);
    for frame in frames {
        let cut = &frame[..frame.len() - 10];
        for (typed, expected) in [
            (b"ls\r".as_slice(), input(b"ls\r")),
            (b"\x1b[A", input(b"\x1b[A")),
            ("\u{E9}".as_bytes(), input("\u{E9}".as_bytes())),
            (&sent(PRESS_A), input(PRESS_A)),
            (b"\x1c", Token::Detach),
            (&frame, paste.clone()),
        ] {
            let mut parser = key_parser(true);
            assert_eq!(parser.feed(cut), []);
            assert_eq!(parser.feed(typed), [expected]);
            assert!(!parser.holding());
        }
    }
}

#[test]
fn a_damaged_compressed_envelope_is_dropped_and_the_next_keys_are_typed() {
    let (_, [_, frame]) = pasted(2000);
    // from the end of the header of zlib to the last bits of the data, where some bits say nothing
    let characters = 12..frame.len() / 3 - 7;
    assert!(characters.len() > 100);
    for at in characters {
        let mut damaged = frame.clone();
        damaged[at * 3 + 2] ^= 0x10;
        let mut parser = key_parser(true);
        let tokens = parser.feed(&[&damaged, b"ls\r".as_slice()].concat());
        assert_eq!(tokens, [input(b"ls\r")], "character {at}");
    }
}

#[test]
fn an_envelope_as_text_of_another_connection_is_text() {
    let (_, frames) = pasted(20);
    for frame in frames {
        let mut other = InputParser::new(true);
        other.read_text_frames(Some(TextChannel::new("another")));
        let mut plain = InputParser::new(true);
        for parser in [&mut other, &mut plain] {
            assert_eq!(parser.feed(&frame), [input(&frame)]);
        }
        let bracketed = [b"\x1b[200~", frame.as_slice(), b"\x1b[201~"].concat();
        assert_eq!(other.feed(&bracketed), [input(&bracketed)]);
    }
}
