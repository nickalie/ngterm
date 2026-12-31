//! The envelopes of a viewer where a Windows console host is on the way to the origin's attach client.
use super::*;
use crate::bridge::framing::{Framing, REPLY_WAIT};
use crate::{ClipboardContent, ClipboardLocation, PaneError, Paste, PasteSource};
use ngterm_core::attach_bridge::{Envelope, Message, VERSION, text::TextChannel};
use ngterm_core::clipboard_wire::{ClipboardStatus, DelegatedReply, DelegatedRequest};
use ngterm_session::attach_tty::input::{Answer, InputParser, Token};

const NONCE: &str = "connection";
/// What an origin of 0.2.11 to 0.2.18 says, then one that reads text, then one of this build.
const APC: &[Message] = &[Message::ApcInput];
const TEXT: &[Message] = &[Message::ApcInput, Message::TextInput];
const COMPRESSED: &[Message] = &[Message::ApcInput, Message::TextInput, Message::CompressedInput];

fn viewer(says: &[Message], configure: impl FnOnce(&mut PaneConfig)) -> Fixture {
    let mut config = PaneConfig::new(SIZE);
    config.attach_bridge = Some(NONCE.into());
    config.legacy_keys = true;
    // no console host of the viewer
    config.bridge_osc_input = true;
    configure(&mut config);
    let fixture = stream(config);
    fixture.says(&[&[Message::Hello], says].concat());
    fixture.feed.deliver(b"\x1b[?2004h\x1b[5n");
    fixture.sent_until(b"\x1b[0n");
    fixture
}

impl Fixture {
    fn delivers(&self, message: Message) {
        let envelope = Envelope {
            version: VERSION,
            nonce: NONCE.into(),
            message,
        };
        self.feed.deliver(&envelope.encode());
    }

    /// Delivers `messages`; the pane has all of them when this returns.
    fn says(&self, messages: &[Message]) {
        for message in messages {
            self.delivers(message.clone());
        }
        self.feed.deliver(b"\x1b[5n");
        self.sent_until(b"\x1b[0n");
    }

    fn pastes(&self, text: &str) -> Result<Paste, PaneError> {
        self.pane
            .paste(text, PasteSource::Clipboard, ClipboardLocation::Standard, false)
    }

    /// What was sent up to an `<end>` typed now.
    fn sent(&self) -> Vec<u8> {
        self.pane.send(b"<end>").unwrap();
        let mut sent = self.sent_until(b"<end>");
        sent.truncate(sent.len() - b"<end>".len());
        sent
    }

    /// The reply to a read of `size` bytes of the clipboard, as sent.
    fn answers_a_read(&self, size: usize) -> Vec<u8> {
        self.delivers(Message::Request {
            id: 1,
            epoch: 1,
            request: DelegatedRequest::ClipboardReadMime {
                bridge: None,
                selection: "c".into(),
                mimes: vec!["image/png".into()],
                list: false,
                name: String::new(),
                granted: false,
                can_remember: false,
            },
        });
        let PaneEvent::ClipboardRead(read) = self.event(|event| matches!(event, PaneEvent::ClipboardRead(_))) else {
            unreachable!()
        };
        self.pane.answer_clipboard_read(
            read.id,
            ClipboardAnswer::Data {
                contents: vec![ClipboardContent {
                    mime: "image/png".into(),
                    data: vec![7; size],
                }],
                available: Vec::new(),
                remember: false,
            },
        );
        let mut sent = self.sent_until_any(&[b"\x1b\\", "\u{FDE1}".as_bytes()]);
        sent.extend(self.sent());
        sent
    }

    fn sent_until_any(&self, ends: &[&[u8]]) -> Vec<u8> {
        let mut sent = Vec::new();
        while !ends.iter().any(|end| sent.ends_with(end)) {
            let Some(Outgoing::Bytes(bytes)) = self.out.next(Some(DEADLINE)).unwrap() else {
                panic!("nothing sent after {} bytes", sent.len())
            };
            sent.extend(bytes);
        }
        sent
    }
}

/// The message in `sent`, as the origin's attach client reads it.
fn read(sent: &[u8]) -> Message {
    let mut parser = InputParser::new(true);
    parser.read_text_frames(Some(TextChannel::new(NONCE)));
    let tokens = parser.feed(sent);
    let [Token::Answer(Answer::Bridge(envelope))] = tokens.as_slice() else {
        panic!("{} tokens, the first {:.200?}", tokens.len(), tokens.first())
    };
    envelope.message.clone()
}

fn text_of(size: usize, line: &str) -> String {
    line.chars().cycle().take(size).collect()
}

#[test]
fn a_paste_past_a_console_host_goes_as_text_that_no_read_cuts() {
    for says in [TEXT, COMPRESSED] {
        let viewer = viewer(says, |_| ());
        for size in [1, 1024, 5 * 1024, 200 * 1024] {
            let text = text_of(size, "line \u{1F600}\n");
            assert_eq!(viewer.pastes(&text), Ok(Paste::Written));
            let sent = viewer.sent();
            assert!(
                sent.iter().all(|byte| *byte >= 0x80),
                "no escape sequence, {size} characters"
            );
            let Message::Paste(paste) = read(&sent) else {
                panic!("no paste")
            };
            assert!(paste.contents[0].data == text.as_bytes(), "{size} characters");
            assert!(!paste.allow_unsafe);
        }
        // the next connection is one of an older client
        viewer.says(&[Message::Hello, Message::ApcInput]);
        assert_eq!(viewer.pastes("x"), Ok(Paste::Written));
        assert!(viewer.sent().starts_with(b"\x1b_"));
    }
}

/// Which form each origin gets, by the kind in its frame.
#[test]
fn only_an_origin_that_says_so_gets_a_compressed_envelope() {
    use ngterm_core::attach_bridge::text::{Payload, Scan};
    let text = text_of(20 * 1024, "    let value = other.value();\n");
    for (says, form, most) in [
        (TEXT, Payload::Json, 20 * 1024),
        (COMPRESSED, Payload::Compressed, 1024),
        // the word of a newer origin comes in any order
        (
            &[Message::CompressedInput, Message::TextInput],
            Payload::Compressed,
            1024,
        ),
    ] {
        let viewer = viewer(says, |_| ());
        assert_eq!(viewer.pastes(&text), Ok(Paste::Written));
        let sent = viewer.sent();
        let Scan::Envelope(sent_as, _) = TextChannel::new(NONCE).scan(&sent) else {
            panic!("no envelope")
        };
        assert_eq!(sent_as, form);
        let characters = sent.len() / 3;
        assert!(characters < most, "{form:?}: {characters} characters");
    }
}

#[test]
fn an_envelope_with_no_console_host_on_the_way_stays_an_apc() {
    for says in [TEXT, COMPRESSED] {
        let viewer = viewer(says, |config| config.legacy_keys = false);
        assert_eq!(viewer.pastes(&text_of(5 * 1024, "line\n")), Ok(Paste::Written));
        assert!(viewer.sent().starts_with(b"\x1b_"));
    }
}

#[test]
fn a_large_clipboard_reply_past_a_console_host_goes_as_text() {
    for says in [TEXT, COMPRESSED] {
        let viewer = viewer(says, |_| ());
        let sent = viewer.answers_a_read(200 * 1024);
        assert!(sent.iter().all(|byte| *byte >= 0x80));
        let Message::Reply {
            reply: DelegatedReply::ClipboardMime { contents, status, .. },
            ..
        } = read(&sent)
        else {
            panic!("no reply")
        };
        assert_eq!((contents[0].data.len(), status), (200 * 1024, ClipboardStatus::Success));
    }
}

#[test]
fn a_clipboard_reply_that_ssh_in_a_console_passes_too_late_is_an_error_at_once() {
    // the reply is one byte value, so its compressed form passes in time
    for (says, size, received, expected) in [
        (TEXT, 20 * 1024, 20 * 1024, ClipboardStatus::Success),
        (TEXT, 200 * 1024, 0, ClipboardStatus::IoError),
        (COMPRESSED, 200 * 1024, 200 * 1024, ClipboardStatus::Success),
    ] {
        let viewer = viewer(says, |config| {
            config.bridge_osc_input = false;
        });
        let Message::Reply {
            reply: DelegatedReply::ClipboardMime { contents, status, .. },
            ..
        } = read(&viewer.answers_a_read(size))
        else {
            panic!("no reply")
        };
        let came: usize = contents.iter().map(|part| part.data.len()).sum();
        assert_eq!((came, status), (received, expected), "{size} bytes");
        let answered = u64::from(expected == ClipboardStatus::Success);
        assert_eq!(viewer.pane.stats().bridged_replies, answered, "{size} bytes");
    }
}

#[test]
fn a_reply_is_in_time_if_it_passes_before_the_origin_gives_its_request_up() {
    assert_eq!(REPLY_WAIT, ngterm_session::server::replies::DELEGATION_WAIT);
    let framing = |legacy_keys, bridge_osc_input| {
        Framing::new(&PaneConfig {
            legacy_keys,
            bridge_osc_input,
            ..PaneConfig::new(SIZE)
        })
    };
    let characters = |count| "\u{E000}".repeat(count).into_bytes();
    let ascii = |count| [b"\x1b_", "a".repeat(count).as_bytes()].concat();
    let ssh_in_a_console = framing(true, false);
    for (count, waited, in_time) in [
        (29_000, 0, true),
        (31_000, 0, false),
        (14_000, 15, true),
        (16_000, 15, false),
        (300, 29, true),
        (300, 30, false),
    ] {
        let waited = Duration::from_secs(waited);
        for (input, presses) in [
            (characters(count), false),
            (characters(2 * count), true),
            (ascii(count), true),
        ] {
            let found = ssh_in_a_console.in_time(&input, presses, waited);
            assert_eq!(found, in_time, "{count} characters after {waited:?}, {:?}", &input[..3]);
        }
    }
    for fast in [framing(true, true), framing(false, true), framing(false, false)] {
        assert!(fast.in_time(&characters(1_000_000), false, Duration::from_secs(29)));
    }
}

/// A console host drops the event or is too slow for the read that follows it.
#[test]
fn a_program_with_paste_events_gets_the_text_itself_past_a_console_host() {
    let text = text_of(60 * 1024, "line\n");
    for (console, osc_input) in [(true, true), (true, false), (false, true)] {
        let viewer = viewer(COMPRESSED, |config| {
            config.legacy_keys = console;
            config.bridge_osc_input = osc_input;
        });
        viewer.feed.deliver(b"\x1b[?5522h");
        viewer.says(&[]);
        assert_eq!(viewer.pastes(&text), Ok(Paste::Written));
        let Message::Paste(paste) = read(&viewer.sent()) else {
            panic!("no paste")
        };
        let carried = paste.contents.first().map(|part| part.data.as_slice());
        assert!(carried == console.then_some(text.as_bytes()), "console host: {console}");
        assert_eq!((paste.text_source, paste.bridge.is_none()), (console, console));
    }
}

#[test]
fn a_paste_that_a_console_host_would_cut_on_the_way_to_an_older_origin_is_refused() {
    let bracketed = b"\x1b[200~short\x1b[201~".as_slice();
    for osc_input in [true, false] {
        let viewer = viewer(APC, |config| config.bridge_osc_input = osc_input);
        assert_eq!(viewer.pastes("short"), Ok(Paste::Written));
        let short = viewer.sent();
        assert!(short.starts_with(b"\x1b_") && short.len() < 2048);
        assert_eq!(viewer.pastes(&"a".repeat(5 * 1024)), Err(PaneError::OlderOrigin));
        assert_eq!(viewer.sent(), b"");
    }
    // an origin that reads only the OSC, which a console host drops: a viewer on Windows never sends one
    for (osc_input, outcome, sent) in [
        (true, Err(PaneError::OlderOrigin), b"".as_slice()),
        (false, Ok(Paste::Written), bracketed),
    ] {
        let viewer = viewer(&[], |config| config.bridge_osc_input = osc_input);
        assert_eq!(viewer.pastes("short"), outcome);
        assert_eq!(viewer.sent(), sent);
    }
}

/// One read of a console host behind piped ssh takes 2048 bytes.
#[test]
fn a_paste_to_an_older_origin_is_never_longer_than_one_read_of_a_console_host() {
    let viewer = viewer(APC, |_| ());
    let mut outcomes = Vec::new();
    for size in (800..=1500).step_by(20) {
        let outcome = viewer.pastes(&"a".repeat(size));
        let sent = viewer.sent().len();
        match outcome {
            Ok(Paste::Written) => assert!((1..=2048).contains(&sent), "{size} characters: {sent} bytes"),
            Err(PaneError::OlderOrigin) => assert_eq!(sent, 0, "{size} characters"),
            other => panic!("{size} characters: {other:?}"),
        }
        outcomes.push(outcome.is_ok());
    }
    assert_eq!((outcomes.first(), outcomes.last()), (Some(&true), Some(&false)));
    assert!(outcomes.is_sorted_by(|a, b| a >= b), "{outcomes:?}");
}

#[test]
fn a_large_clipboard_reply_to_an_older_origin_is_an_error_and_no_text() {
    let viewer = viewer(APC, |_| ());
    let sent = viewer.answers_a_read(5 * 1024);
    assert!(sent.len() < 2048);
    let Message::Reply {
        reply: DelegatedReply::ClipboardMime { contents, status, .. },
        ..
    } = read(&sent)
    else {
        panic!("no reply")
    };
    assert_eq!((contents.len(), status), (0, ClipboardStatus::IoError));
}
