use super::*;
use crate::attach_tty::input::{InputParser, Token};

fn relay() -> Relay {
    let mut relay = Relay::new(None, GridSize { cols: 80, rows: 24 }, None);
    relay.enable_bridge(Some("connection".into()));
    relay.reply_owner(true);
    relay
}
fn request(id: u64) -> Delegated {
    Delegated {
        native_alias: Some(crate::protocol::ClipboardAlias("native-secret-alias".into())),
        id,
        epoch: 7,
        request: DelegatedRequest::ClipboardReadMime {
            bridge: None,
            selection: "c".into(),
            mimes: vec!["image/png".into()],
            list: true,
            name: "Evil Program".into(),
            granted: true,
            can_remember: true,
        },
    }
}
#[test]
fn negotiation_is_immediate_and_requests_preserve_consent_without_the_native_alias() {
    let now = Instant::now();
    let mut relay = relay();
    let mut fx = Effects::default();
    relay.start(true, now, &mut fx);
    let mut decoder = ngterm_core::attach_bridge::Decoder::default();
    let messages: Vec<_> = decoder
        .feed(&fx.stdout)
        .into_iter()
        .filter_map(|part| match part {
            ngterm_core::attach_bridge::Part::Envelope(envelope) => Some(envelope.message),
            ngterm_core::attach_bridge::Part::Bytes(_) => None,
        })
        .collect();
    assert_eq!(
        messages,
        [
            Message::Hello,
            Message::ApcInput,
            Message::TextInput,
            Message::CompressedInput
        ],
        "the Hello says which envelopes are read"
    );
    fx = Effects::default();
    let expected = request(1).request;
    relay.delegated(request(1), now, &mut fx);
    let parts = decoder.feed(&fx.stdout);
    let [
        ngterm_core::attach_bridge::Part::Envelope(Envelope {
            message:
                Message::Request {
                    request,
                    id: 1,
                    epoch: 7,
                },
            ..
        }),
    ] = parts.as_slice()
    else {
        panic!("{parts:?}");
    };
    assert_eq!(request, &expected);
    assert!(!String::from_utf8_lossy(&fx.stdout).contains("native-secret-alias"));
    assert!(fx.outgoing.is_empty());
}
#[test]
fn real_completion_remember_and_stale_nonce_epoch_id_are_preserved() {
    let now = Instant::now();
    let mut relay = relay();
    let nonce = relay.bridge_nonce.clone().unwrap();
    let mut fx = Effects::default();
    relay.delegated(request(1), now, &mut fx);
    let reply = DelegatedReply::ClipboardMime {
        contents: Vec::new(),
        available: vec!["image/png".into()],
        remember: true,
        status: crate::protocol::ClipboardStatus::Success,
    };
    for (nonce, id, epoch) in [("wrong".to_owned(), 1, 7), (nonce.clone(), 1, 6), (nonce.clone(), 2, 7)] {
        relay.bridge_answer(
            Envelope {
                version: VERSION,
                nonce,
                message: Message::Reply {
                    id,
                    epoch,
                    reply: reply.clone(),
                },
            },
            &mut fx,
        );
    }
    assert!(fx.outgoing.is_empty());
    let envelope = Envelope {
        version: VERSION,
        nonce,
        message: Message::Reply {
            id: 1,
            epoch: 7,
            reply: reply.clone(),
        },
    };
    let mut input = InputParser::new(true);
    for byte in envelope.encode() {
        for token in input.feed(&[byte]) {
            let Token::Answer(answer) = token else {
                panic!("{token:?}");
            };
            relay.answer(answer, now, &mut fx);
        }
        if input.held().is_none() {
            assert!(input.flush(false).is_empty());
        }
    }
    assert!(matches!(fx.outgoing.as_slice(), [Outgoing::Answer(_, answer)] if answer == &reply));
    relay.reattached();
    relay.bridge_answer(envelope, &mut fx);
    assert_eq!(fx.outgoing.len(), 1);
}

fn viewer_request(relay: &mut Relay, request: Delegated, now: Instant) -> Envelope {
    let mut fx = Effects::default();
    relay.delegated(request, now, &mut fx);
    ngterm_core::attach_bridge::Decoder::default()
        .feed(&fx.stdout)
        .into_iter()
        .find_map(|part| match part {
            ngterm_core::attach_bridge::Part::Envelope(envelope)
                if matches!(envelope.message, Message::Request { .. }) =>
            {
                Some(envelope)
            }
            _ => None,
        })
        .expect("the viewer must receive the delegated request")
}

fn denied_reply(mut envelope: Envelope) -> Envelope {
    let Message::Request { id, epoch, .. } = envelope.message else {
        panic!("a viewer request was expected");
    };
    envelope.message = Message::Reply {
        id,
        epoch,
        reply: DelegatedReply::Denied,
    };
    envelope
}

#[test]
fn a_prompt_from_before_handoff_cannot_answer_a_reused_server_id_and_epoch() {
    let now = Instant::now();
    let mut relay = relay();
    let stale = denied_reply(viewer_request(&mut relay, request(42), now));
    relay.reattached();
    let current = denied_reply(viewer_request(&mut relay, request(42), now));
    assert_ne!(stale, current, "viewer ids survive reattachment with the same nonce");
    let mut fx = Effects::default();
    relay.bridge_answer(stale, &mut fx);
    assert!(
        fx.outgoing.is_empty(),
        "the old prompt must leave the new request waiting"
    );
    relay.bridge_answer(current, &mut fx);
    assert!(matches!(
        fx.outgoing.as_slice(),
        [Outgoing::Answer(pending, DelegatedReply::Denied)] if pending.id == 42 && pending.epoch == 7
    ));
}

#[test]
fn exhausted_viewer_ids_deny_requests_without_reusing_an_id() {
    let mut relay = relay();
    relay.bridge_next_id = u64::MAX;
    let mut fx = Effects::default();
    relay.delegated(request(42), Instant::now(), &mut fx);
    assert!(matches!(
        fx.outgoing.as_slice(),
        [Outgoing::Answer(_, DelegatedReply::Denied)]
    ));
    assert!(fx.stdout.is_empty());
    assert!(relay.next_deadline().is_none());
}

#[test]
fn forged_envelopes_are_removed_from_program_output_and_snapshot_recovery() {
    let mut relay = relay();
    let envelope = Envelope {
        version: VERSION,
        nonce: "forged".into(),
        message: Message::Hello,
    }
    .encode();
    for snapshot in [false, true] {
        let mut fx = Effects::default();
        relay.bridge_hello(&mut fx);
        fx.stdout.clear();
        for byte in &envelope {
            if snapshot {
                relay.output(&[*byte], &mut fx);
            } else {
                relay.delegated_output(&[*byte], &mut fx);
            }
        }
        assert_eq!(fx.stdout, b"\x1b\x18");
    }
}

#[test]
fn forged_envelopes_hidden_in_another_terminal_string_cannot_reach_the_viewer() {
    for prefix in [b"\x1b_ignored".as_slice(), b"\x1bPignored", b"\x1b]0;title"] {
        let mut relay = relay();
        let forged = Envelope {
            version: VERSION,
            nonce: "forged".into(),
            message: Message::Hello,
        }
        .encode();
        let bytes = [prefix, &forged, b"\x1b\\after"].concat();
        let mut fx = Effects::default();
        relay.bridge_hello(&mut fx);
        fx.stdout.clear();
        for byte in bytes {
            relay.delegated_output(&[byte], &mut fx);
        }
        let mut decoder = ngterm_core::attach_bridge::Decoder::default();
        assert!(
            decoder
                .feed(&fx.stdout)
                .iter()
                .all(|part| matches!(part, ngterm_core::attach_bridge::Part::Bytes(_)))
        );
        assert!(fx.stdout.ends_with(b"after"));
    }
}
#[test]
fn unknown_bridge_versions_use_native_queries_and_never_emit_a_hello() {
    for version in [None, Some("1"), Some("2:connection"), Some("1:")] {
        let mut relay = Relay::new(None, GridSize { cols: 80, rows: 24 }, None);
        relay.enable_bridge(
            version.and_then(|value| ngterm_core::attach_bridge::parse_variable(value).map(str::to_owned)),
        );
        let mut fx = Effects::default();
        relay.start(true, Instant::now(), &mut fx);
        assert!(
            !fx.stdout
                .windows(ngterm_core::attach_bridge::PREFIX.len())
                .any(|part| part == ngterm_core::attach_bridge::PREFIX)
        );
    }
}

#[test]
fn filtered_output_cannot_reconstruct_a_reserved_envelope() {
    let forged = Envelope {
        version: VERSION,
        nonce: "connection".into(),
        message: Message::Hello,
    }
    .encode();
    let at = b"\x1b]777;ngterm-".len();
    let bytes = [&forged[..at], b"\x1b[c", &forged[at..], b"after"].concat();
    for snapshot in [false, true] {
        for split in 0..=bytes.len() {
            let mut relay = relay();
            let mut fx = Effects::default();
            relay.bridge_hello(&mut fx);
            fx.stdout.clear();
            for part in [&bytes[..split], &bytes[split..]] {
                if snapshot {
                    relay.output(part, &mut fx);
                } else {
                    relay.delegated_output(part, &mut fx);
                }
            }
            let parts = ngterm_core::attach_bridge::Decoder::default().feed(&fx.stdout);
            assert!(
                parts
                    .iter()
                    .all(|part| matches!(part, ngterm_core::attach_bridge::Part::Bytes(_))),
                "{snapshot} {split}: {parts:?}"
            );
            assert!(fx.stdout.ends_with(b"after"));
        }
    }
}

#[test]
fn follower_and_initial_attaches_forward_both_content_pastes_and_lazy_bridges() {
    let mut relay = relay();
    relay.reply_owner(false);
    let paste = crate::protocol::ClipboardPaste {
        bridge: None,
        contents: vec![crate::protocol::ClipboardRepresentation {
            mime: "text/plain".into(),
            data: b"hello".to_vec(),
        }],
        text_source: false,
        selection: "c".into(),
        allow_unsafe: false,
    };
    let mut fx = Effects::default();
    let mut envelope = Envelope {
        version: VERSION,
        nonce: relay.bridge_nonce.clone().unwrap(),
        message: Message::Paste(paste.clone()),
    };
    relay.bridge_answer(envelope.clone(), &mut fx);
    assert!(matches!(fx.outgoing.as_slice(), [Outgoing::Paste(got)] if *got == paste));
    let Message::Paste(paste) = &mut envelope.message else {
        unreachable!()
    };
    paste.bridge = Some(crate::protocol::ClipboardPasteBridge {
        id: "lazy".into(),
        available: vec!["text/plain".into()],
    });
    relay.bridge_answer(envelope.clone(), &mut fx);
    assert_eq!(fx.outgoing.len(), 2);
    assert!(matches!(&fx.outgoing[1], Outgoing::Paste(paste) if envelope.message == Message::Paste(paste.clone())));
}

#[test]
fn a_second_viewer_request_is_denied_while_the_first_waits() {
    let now = Instant::now();
    let mut relay = relay();
    let first = viewer_request(&mut relay, request(1), now);
    let mut fx = Effects::default();
    relay.delegated(request(2), now, &mut fx);
    assert!(fx.stdout.is_empty());
    assert!(matches!(
        fx.outgoing.as_slice(),
        [Outgoing::Answer(pending, DelegatedReply::Denied)] if pending.id == 2
    ));
    relay.bridge_answer(denied_reply(first), &mut fx);
    assert!(matches!(
        &fx.outgoing[1..],
        [Outgoing::Answer(pending, DelegatedReply::Denied)] if pending.id == 1
    ));
}

#[test]
fn an_unanswered_viewer_request_is_denied_at_its_deadline_and_never_written_late() {
    let now = Instant::now();
    let mut relay = relay();
    let mut fx = Effects::default();
    relay.output(b"\x1b]0;title", &mut fx);
    fx = Effects::default();
    relay.delegated(request(1), now, &mut fx);
    assert!(fx.stdout.is_empty(), "the request waits for the title's end");
    relay.tick(now + DELEGATION_WAIT, &mut fx);
    assert!(matches!(
        fx.outgoing.as_slice(),
        [Outgoing::Answer(pending, DelegatedReply::Denied)] if pending.id == 1
    ));
    assert!(fx.stdout.is_empty());
    relay.output(b"\x07after", &mut fx);
    assert!(
        ngterm_core::attach_bridge::Decoder::default()
            .feed(&fx.stdout)
            .iter()
            .all(|part| matches!(part, ngterm_core::attach_bridge::Part::Bytes(_))),
        "the expired request never reaches the viewer"
    );
    relay.bridge_answer(
        Envelope {
            version: VERSION,
            nonce: "connection".into(),
            message: Message::Reply {
                id: 1,
                epoch: 7,
                reply: DelegatedReply::Denied,
            },
        },
        &mut fx,
    );
    assert_eq!(fx.outgoing.len(), 1);
    assert!(relay.next_deadline().is_none());
}

#[test]
fn viewer_messages_other_than_replies_and_pastes_complete_nothing() {
    let now = Instant::now();
    let mut relay = relay();
    let request = viewer_request(&mut relay, request(1), now);
    let mut fx = Effects::default();
    for message in [Message::Hello, request.message.clone()] {
        relay.bridge_answer(
            Envelope {
                version: VERSION,
                nonce: request.nonce.clone(),
                message,
            },
            &mut fx,
        );
    }
    assert!(fx.outgoing.is_empty());
    relay.bridge_answer(denied_reply(request), &mut fx);
    assert_eq!(fx.outgoing.len(), 1);
}

/// A snapshot that pushes the Kitty keyboard flags.
const SNAPSHOT: &[u8] = b"\x1b[>1ukeys-ready";

/// What a managed bridge client writes for one role change after its hello, in the server's order: the role, then the
/// connection's first snapshot.
fn role_written(roles_in_bridge: bool) -> Vec<u8> {
    let now = Instant::now();
    let mut relay = Relay::new(Some("n1".into()), GridSize { cols: 80, rows: 24 }, None);
    relay.enable_bridge(Some("connection".into()));
    relay.report_roles_in_bridge(roles_in_bridge);
    let mut fx = Effects::default();
    relay.start(false, now, &mut fx);
    let mut fx = Effects::default();
    relay.role(LeadRole::Leader, 5, now, &mut fx);
    assert!(
        fx.stdout.is_empty(),
        "the role went before the snapshot: {:?}",
        fx.stdout
    );
    relay.snapshot_begin();
    relay.output(SNAPSHOT, &mut fx);
    relay.snapshot_end(now, &mut fx);
    fx.stdout
}

#[test]
fn a_client_behind_conpty_sends_its_role_in_the_bridge_after_the_snapshot_and_the_title() {
    let written = role_written(true);
    let title = b"\x1b]2;ngterm-live-role;n1:leader:5\x1b\\";
    let parts = ngterm_core::attach_bridge::Decoder::default().feed(&written);
    let [
        ngterm_core::attach_bridge::Part::Bytes(bytes),
        ngterm_core::attach_bridge::Part::Envelope(envelope),
    ] = parts.as_slice()
    else {
        panic!("{parts:?}");
    };
    assert_eq!(bytes, &[SNAPSHOT, title].concat());
    assert_eq!(
        envelope,
        &Envelope {
            version: VERSION,
            nonce: "connection".into(),
            message: Message::Role("ngterm-live-role;n1:leader:5".into()),
        }
    );
}

#[test]
fn a_client_in_a_posix_terminal_sends_its_role_as_the_title_only_after_the_snapshot() {
    assert_eq!(
        role_written(false),
        [SNAPSHOT, b"\x1b]2;ngterm-live-role;n1:leader:5\x1b\\"].concat()
    );
}

/// What the viewer is told of key records while the session's console host writes each of `outputs`.
fn announcements(windows: bool, bridge: bool, outputs: &[&[u8]]) -> Vec<Vec<bool>> {
    let mut relay = Relay::new(None, GridSize { cols: 80, rows: 24 }, None);
    relay.enable_bridge(bridge.then(|| "connection".into()));
    relay.read_key_records(windows);
    let mut decoder = ngterm_core::attach_bridge::Decoder::default();
    let mut told = |stdout: &[u8]| {
        decoder
            .feed(stdout)
            .into_iter()
            .filter_map(|part| match part {
                ngterm_core::attach_bridge::Part::Envelope(envelope) => match envelope.message {
                    Message::KeyRecords(on) => Some(on),
                    _ => None,
                },
                ngterm_core::attach_bridge::Part::Bytes(bytes) => {
                    assert!(!bytes.windows(4).any(|part| part == b"9001"), "{bytes:?}");
                    None
                }
            })
            .collect::<Vec<_>>()
    };
    let mut fx = Effects::default();
    relay.start(true, Instant::now(), &mut fx);
    relay.snapshot_end(Instant::now(), &mut fx);
    assert!(told(&fx.stdout).is_empty(), "the session did not ask yet");
    outputs
        .iter()
        .map(|output| {
            let mut fx = Effects::default();
            relay.output(output, &mut fx);
            told(&fx.stdout)
        })
        .collect()
}

#[test]
fn a_client_on_windows_tells_the_viewer_once_when_the_console_host_asks_for_key_records() {
    let outputs = [
        b"\x1b[?9001h\x1b[?1004h".as_slice(),
        b"\x1b[?9001hprompt",
        b"\x1b[?25;9001l",
        b"text",
    ];
    assert_eq!(
        announcements(true, true, &outputs),
        [vec![true], vec![], vec![false], vec![]]
    );
    let none = vec![Vec::<bool>::new(); outputs.len()];
    assert_eq!(announcements(false, true, &outputs), none, "a client on another system");
    assert_eq!(announcements(true, false, &outputs), none, "the plain attach");
}

/// The messages that the viewer gets while a snapshot starts, gives `snapshot` and ends; `reset`: it is the first one of
/// a new connection.
fn told_by_snapshot(relay: &mut Relay, reset: bool, snapshot: &[u8]) -> [Vec<Message>; 3] {
    let mut decoder = ngterm_core::attach_bridge::Decoder::default();
    let mut messages = |fx: &Effects| {
        decoder
            .feed(&fx.stdout)
            .into_iter()
            .filter_map(|part| match part {
                ngterm_core::attach_bridge::Part::Envelope(envelope) => Some(envelope.message),
                ngterm_core::attach_bridge::Part::Bytes(_) => None,
            })
            .collect::<Vec<_>>()
    };
    let [mut begin, mut chunk, mut end] = [Effects::default(), Effects::default(), Effects::default()];
    relay.snapshot_begin();
    if reset {
        relay.output(crate::server::snapshot::RESYNC_RESET, &mut begin);
    }
    relay.output(snapshot, &mut chunk);
    relay.snapshot_end(Instant::now(), &mut end);
    [&begin, &chunk, &end].map(&mut messages)
}

#[test]
fn a_viewer_keeps_its_key_records_over_a_snapshot_until_its_end_says_otherwise() {
    let mut relay = relay();
    relay.read_key_records(true);
    let (asks, silent) = (b"\x1b[?9001hprompt".as_slice(), b"prompt".as_slice());
    let hello = vec![
        Message::Hello,
        Message::ApcInput,
        Message::TextInput,
        Message::CompressedInput,
    ];
    let none = Vec::new();
    let (on, off) = (vec![Message::KeyRecords(true)], vec![Message::KeyRecords(false)]);
    for (connection, snapshot, word) in [
        ("the first one", asks, &on),
        ("the session still asks", asks, &none),
        ("the session asks no more", silent, &off),
        ("the session asks again", asks, &on),
    ] {
        assert_eq!(
            told_by_snapshot(&mut relay, true, snapshot),
            [hello.clone(), none.clone(), word.clone()],
            "{connection}"
        );
        relay.reattached();
    }
    told_by_snapshot(&mut relay, true, asks);
    for (snapshot, word) in [(asks, &none), (silent, &off)] {
        let told = told_by_snapshot(&mut relay, false, snapshot);
        assert_eq!(told, [none.clone(), none.clone(), word.clone()], "a resync");
    }
}

#[test]
fn the_word_on_key_records_waits_for_the_end_of_the_programs_sequence() {
    let outputs = [b"\x1b[?9001h\x1b]0;ti".as_slice(), b"tle\x07"];
    assert_eq!(announcements(true, true, &outputs), [vec![], vec![true]]);
}

#[test]
fn a_viewer_that_attaches_to_a_running_session_is_told_from_its_snapshot() {
    for (output, asks) in [
        (b"\x1b[?9001h\x1b[?1004hprompt".as_slice(), true),
        (b"\x1b[?9001hprompt\x1b[?9001l", false),
        (b"prompt", false),
    ] {
        let mut session = ngterm_ghostty_vt::Terminal::new(80, 24).unwrap();
        session
            .set_continuation_limit(crate::server::snapshot::CONTINUATION_LIMIT)
            .unwrap();
        session.vt_write(output);
        let snapshot = crate::server::snapshot::capture(&mut session, crate::server::snapshot::Kind::Attach).unwrap();
        let mut relay = relay();
        relay.read_key_records(true);
        let [_, _, end] = told_by_snapshot(&mut relay, false, &snapshot);
        assert_eq!(end == [Message::KeyRecords(true)], asks, "{output:?}");
    }
}

fn told(relay: &mut Relay) -> Vec<Message> {
    let mut fx = Effects::default();
    relay.output(b"text", &mut fx);
    ngterm_core::attach_bridge::Decoder::default()
        .feed(&fx.stdout)
        .into_iter()
        .filter_map(|part| match part {
            ngterm_core::attach_bridge::Part::Envelope(envelope) => Some(envelope.message),
            ngterm_core::attach_bridge::Part::Bytes(_) => None,
        })
        .collect()
}

#[test]
fn a_viewer_is_told_once_per_connection_that_the_server_clears_the_screen() {
    let mut relay = relay();
    relay.start(true, Instant::now(), &mut Effects::default());
    relay.server_clears_screen(true);
    assert_eq!(told(&mut relay), [Message::ClearsScreen]);
    assert_eq!(told(&mut relay), []);
    relay.reattached();
    relay.server_clears_screen(false);
    assert_eq!(told(&mut relay), hello());
    relay.reattached();
    relay.server_clears_screen(true);
    assert_eq!(told(&mut relay), [hello(), vec![Message::ClearsScreen]].concat());
}

#[test]
fn a_viewers_clear_goes_to_the_server_only_under_the_connections_nonce() {
    let mut relay = relay();
    for (nonce, clears) in [("forged", 0), ("connection", 1)] {
        let mut fx = Effects::default();
        let envelope = Envelope {
            version: VERSION,
            nonce: nonce.into(),
            message: Message::Clear(crate::protocol::Clear::Terminal),
        };
        relay.answer(Answer::Bridge(envelope), Instant::now(), &mut fx);
        assert_eq!(fx.outgoing.len(), clears);
        assert!(
            fx.outgoing
                .iter()
                .all(|sent| matches!(sent, Outgoing::Clear(crate::protocol::Clear::Terminal)))
        );
    }
}
