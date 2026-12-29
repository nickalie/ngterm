//! The envelopes of a viewer where a Windows console host is on the way to the origin's attach client.
use super::*;
use crate::bridge::framing::{Framing, REPLY_WAIT};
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
fn a_clipboard_reply_that_ssh_in_a_console_passes_too_late_is_an_error_at_once() {
    for (size, received, expected) in [
        (20 * 1024, 20 * 1024, ClipboardStatus::Success),
        (200 * 1024, 0, ClipboardStatus::IoError),
    ] {
        let viewer = viewer(&[Message::ApcInput, Message::TextInput], |config| {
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
    let ssh_in_a_console = framing(true, false);
    for (count, waited, in_time) in [
        (44_000, 0, true),
        (46_000, 0, false),
        (22_000, 15, true),
        (24_000, 15, false),
        (300, 29, true),
        (300, 30, false),
    ] {
        let found = ssh_in_a_console.in_time(&characters(count), Duration::from_secs(waited));
        assert_eq!(found, in_time, "{count} characters after {waited} s");
    }
    for fast in [framing(true, true), framing(false, true), framing(false, false)] {
        assert!(fast.in_time(&characters(1_000_000), Duration::from_secs(29)));
    }
}

#[test]
fn a_plain_paste_that_ssh_would_take_as_its_own_command_is_refused() {
    let long = "a".repeat(3000);
    for windows_origin in [true, false] {
        let viewer = viewer(&[Message::ApcInput], |config| config.windows_origin = windows_origin);
        for line in ["\n~~~\n", "\r\n~.", "\r~?"] {
            let text = format!("{long}{line}");
            assert_eq!(viewer.pastes(&text), Err(PaneError::OlderOrigin), "{line:?}");
            assert_eq!(viewer.sent(), b"", "{line:?}");
        }
        for line in ["\n~/bin\n", " ~~~\n", "\n~"] {
            let text = format!("{long}{line}");
            assert_eq!(viewer.pastes(&text), Ok(Paste::Written), "{line:?}");
            let bracketed = [b"\x1b[200~", text.as_bytes(), b"\x1b[201~"].concat();
            assert_eq!(viewer.sent(), bracketed, "{line:?}");
        }
        // bracket marks stand before the first line and after the last one
        for (text, unmarked) in [
            (format!("~~~{long}"), None),
            (format!("~.{long}"), None),
            (format!("{long}\n~"), None),
            (format!("~/bin{long}"), Some(format!("~/bin{long}"))),
            (format!("{long}\n~a"), Some(format!("{long}\r~a"))),
        ] {
            let name = [&text[..4], &text[text.len() - 4..]];
            viewer.feed.deliver(b"\x1b[?2004h");
            viewer.says(&[]);
            assert_eq!(viewer.pastes(&text), Ok(Paste::Written), "{name:?}");
            let marked = [b"\x1b[200~", text.as_bytes(), b"\x1b[201~"].concat();
            assert_eq!(viewer.sent(), marked, "{name:?}");
            viewer.feed.deliver(b"\x1b[?2004l");
            viewer.says(&[]);
            let outcome = viewer
                .pane
                .paste(&text, PasteSource::Clipboard, ClipboardLocation::Standard, true);
            let expected = unmarked
                .as_ref()
                .map_or(Err(PaneError::OlderOrigin), |_| Ok(Paste::Written));
            assert_eq!(outcome, expected, "{name:?}");
            assert_eq!(viewer.sent(), unmarked.unwrap_or_default().into_bytes(), "{name:?}");
        }
    }
}

#[test]
fn a_program_that_could_not_read_a_large_paste_after_its_event_gets_it_as_text() {
    let new = [Message::ApcInput, Message::TextInput];
    let older = [Message::ApcInput];
    for (says, osc_input, size, event) in [
        // ssh in a console
        (&new[..], false, 40 * 1024, true),
        (&new[..], false, 60 * 1024, false),
        // piped ssh
        (&new[..], true, 200 * 1024, true),
        (&older[..], true, 512, true),
        (&older[..], true, 5 * 1024, false),
        (&[], false, 10, false),
    ] {
        let case = format!("{} messages, OSC {osc_input}, {size} bytes", says.len());
        let viewer = viewer(says, |config| {
            config.bridge_osc_input = osc_input;
            config.windows_origin = false;
        });
        viewer.feed.deliver(b"\x1b[?5522h");
        viewer.says(&[]);
        let text = text_of(size, "line\n");
        assert_eq!(viewer.pastes(&text), Ok(Paste::Written), "{case}");
        let sent = viewer.sent();
        let bracketed = [b"\x1b[200~", text.as_bytes(), b"\x1b[201~"].concat();
        if !event && !says.contains(&Message::TextInput) {
            assert!(sent == bracketed, "{case}: {} bytes sent", sent.len());
            continue;
        }
        let Message::Paste(paste) = read(&sent) else {
            panic!("{case}: no paste")
        };
        let Some(bridge) = paste.bridge else {
            assert!(!event && paste.text_source, "{case}");
            assert!(paste.contents[0].data == text.as_bytes(), "{case}");
            continue;
        };
        assert!(event && paste.contents.is_empty(), "{case}");
        viewer.delivers(Message::Request {
            id: u64::MAX,
            epoch: u64::MAX,
            request: DelegatedRequest::ClipboardReadMime {
                bridge: Some(bridge.id),
                selection: "c".into(),
                mimes: bridge.available,
                list: false,
                name: String::new(),
                granted: true,
                can_remember: false,
            },
        });
        let reply = viewer.sent_until_any(&[b"\x1b\\", "\u{FDE1}".as_bytes()]);
        let Message::Reply {
            reply: DelegatedReply::ClipboardMime { contents, status, .. },
            ..
        } = read(&reply)
        else {
            panic!("{case}: no reply")
        };
        assert_eq!(status, ClipboardStatus::Success, "{case}");
        assert!(contents[0].data == text.as_bytes(), "{case}");
    }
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
