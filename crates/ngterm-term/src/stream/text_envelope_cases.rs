//! The envelopes of a viewer where a Windows console host is on the way to the origin's attach client.
use super::*;
use crate::{ClipboardContent, ClipboardLocation, PaneError, Paste, PasteSource};
use ngterm_core::attach_bridge::{Envelope, Message, VERSION, text::TextChannel};
use ngterm_core::clipboard_wire::{ClipboardStatus, DelegatedReply, DelegatedRequest};
use ngterm_session::attach_tty::input::{Answer, InputParser, Token};

const NONCE: &str = "connection";

fn viewer(says: &[Message], configure: impl FnOnce(&mut PaneConfig)) -> Fixture {
    let mut config = PaneConfig::new(SIZE);
    config.attach_bridge = Some(NONCE.into());
    config.legacy_keys = true;
    config.windows_origin = true;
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
        panic!("{} tokens", tokens.len())
    };
    envelope.message.clone()
}

fn text_of(size: usize, line: &str) -> String {
    line.chars().cycle().take(size).collect()
}

#[test]
fn a_paste_past_a_console_host_goes_as_text_that_no_read_cuts() {
    let viewer = viewer(&[Message::ApcInput, Message::TextInput], |_| ());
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
        assert!(!paste.allow_unsafe && !paste.text_source);
    }
    // the next connection is one of an older client
    viewer.says(&[Message::Hello, Message::ApcInput]);
    assert_eq!(viewer.pastes("x"), Ok(Paste::Written));
    assert!(viewer.sent().starts_with(b"\x1b_"));
}

#[test]
fn an_envelope_with_no_console_host_on_the_way_stays_an_apc() {
    let viewer = viewer(&[Message::ApcInput, Message::TextInput], |config| {
        config.legacy_keys = false;
        config.windows_origin = false;
    });
    assert_eq!(viewer.pastes(&text_of(5 * 1024, "line\n")), Ok(Paste::Written));
    assert!(viewer.sent().starts_with(b"\x1b_"));
}

#[test]
fn a_large_clipboard_reply_past_a_console_host_goes_as_text() {
    let viewer = viewer(&[Message::ApcInput, Message::TextInput], |_| ());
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

#[test]
fn an_older_origin_past_a_console_host_gets_only_what_reaches_its_program_whole() {
    let letters = text_of(5 * 1024, "a \u{E9} \u{416} \u{65E5};");
    let symbols = text_of(5 * 1024, "a \u{20AC};");
    let bracketed = |text: &str| [b"\x1b[200~", text.as_bytes(), b"\x1b[201~"].concat();
    for (windows_origin, osc_input, says) in [
        (true, true, vec![Message::ApcInput]),
        (false, true, vec![Message::ApcInput]),
        (true, true, vec![]),
        (true, false, vec![]),
    ] {
        let apc = !says.is_empty();
        let viewer = viewer(&says, |config| {
            config.windows_origin = windows_origin;
            config.bridge_osc_input = osc_input;
        });
        assert_eq!(viewer.pastes("short"), Ok(Paste::Written));
        let short = viewer.sent();
        if apc {
            assert!(short.starts_with(b"\x1b_") && short.len() < 2048);
        } else {
            assert_eq!(short, bracketed("short"), "a console host drops the OSC");
        }
        assert_eq!(viewer.pastes(&letters), Ok(Paste::Written));
        assert_eq!(viewer.sent(), bracketed(&letters));
        // an older client on Windows drops each symbol
        let (outcome, sent) = if windows_origin {
            (Err(PaneError::OlderOrigin), Vec::new())
        } else {
            (Ok(Paste::Written), bracketed(&symbols))
        };
        assert_eq!(viewer.pastes(&symbols), outcome);
        assert_eq!(viewer.sent(), sent);
    }
}

#[test]
fn a_large_clipboard_reply_to_an_older_origin_is_an_error_and_no_text() {
    let viewer = viewer(&[Message::ApcInput], |_| ());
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
