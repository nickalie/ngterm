//! A shown pane and its session's stream together on the whole core: the lead a reattach takes back, the panes the
//! phone leads reported to the origin, and a session the origin ended closing without the ended notice.

use std::time::Instant;

use futures_lite::future::block_on;
use ngterm_core::live::lead::RECLAIM_VARIABLE;
use ngterm_core::remote::frames::{
    self, Body, PresentationFrame, PresentationHello, PresentationLeadReport, PresentationMode, PresentationSnapshot,
};
use ngterm_core::remote::hub::{ENDED_KIND, LEAD_REPORT_KIND};
use ngterm_core::remote::origin::OriginShell;
use ngterm_core::remote::ssh::{SESSION_GONE, present_tail};

use super::pane_tests::{
    Fixture, MACHINE, QUIET, SESSION, WAIT, lead_of, listing, pane_uuid, reference, role_title, send,
};
use crate::api::MobileEvent;
use crate::pane::{PaneEnd, PaneNotice, PaneRole};
use crate::transport::fake::Opened;
use crate::transport::{ChannelEnd, ChannelInput, ChannelPeer};

/// The session's stream, opened on the core's attach and answered with `kinds`, and the next revision to send.
struct Stream {
    peer: ChannelPeer,
    rev: i64,
}

impl Stream {
    fn open(fixture: &mut Fixture, kinds: &[&str]) -> Self {
        block_on(fixture.core.attach_session(MACHINE.to_owned(), SESSION.to_owned())).unwrap();
        let tail = present_tail(OriginShell::Posix, SESSION).unwrap();
        let opened = fixture.opened(|opened| opened.command == tail);
        let mut stream = Self {
            peer: opened.peer,
            rev: 0,
        };
        stream.deliver(Body::Hello(PresentationHello {
            version: frames::VERSION,
            kinds: kinds.iter().map(|kind| (*kind).to_owned()).collect(),
            mode: PresentationMode::Mirror,
            device: None,
        }));
        stream.deliver(Body::Snapshot(PresentationSnapshot::default()));
        stream
    }

    fn deliver(&mut self, body: Body) {
        self.deliver_together([body]);
    }

    /// Delivers `bodies` as one chunk.
    fn deliver_together<const N: usize>(&mut self, bodies: [Body; N]) {
        let mut lines = Vec::new();
        for body in bodies {
            self.rev += 1;
            let frame = PresentationFrame {
                generation: 1,
                rev: self.rev,
                body,
            };
            lines.extend(frames::encode(&frame).unwrap());
        }
        send(&self.peer, &lines);
    }

    /// What the core sent down the stream until one frame `matches`, that one included.
    fn until(&mut self, matches: impl Fn(&Body) -> bool) -> Vec<Body> {
        let deadline = Instant::now() + WAIT;
        let (mut bodies, mut partial) = (Vec::new(), Vec::new());
        loop {
            match self.peer.try_input() {
                Some(ChannelInput::Data(data)) => partial.extend(data),
                Some(_) => {}
                None => {
                    assert!(Instant::now() < deadline, "no such frame; sent {bodies:?}");
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
            }
            while let Some(at) = partial.iter().position(|byte| *byte == b'\n') {
                let line: Vec<u8> = partial.drain(..=at).collect();
                let body = frames::decode(&line[..line.len() - 1]).unwrap().body;
                let found = matches(&body);
                bodies.push(body);
                if found {
                    return bodies;
                }
            }
        }
    }
}

pub(super) fn reclaim_of(command: &str) -> Option<String> {
    let key = format!("{RECLAIM_VARIABLE}=");
    let at = command.find(&key)? + key.len();
    Some(command[at..].chars().take_while(char::is_ascii_hexdigit).collect())
}

fn notice(fixture: &Fixture) -> Option<PaneNotice> {
    fixture.next(|event| match event {
        MobileEvent::PaneNotice { pane, notice } if pane == reference() => Some(notice),
        _ => None,
    })
}

/// Shows the pane, its attach reporting `role`.
pub(super) fn shown_as(fixture: &mut Fixture, role: &str) -> Opened {
    fixture.show();
    let opened = fixture.attach();
    let nonce = lead_of(&opened.command).nonce;
    fixture.attached();
    send(&opened.peer, &role_title(&nonce, role, 1));
    while fixture.lead().0.is_none() {}
    opened
}

fn exit_after_the_gone_guard(opened: Opened) {
    send(&opened.peer, format!("{SESSION_GONE}\r\n").as_bytes());
    block_on(opened.peer.end(ChannelEnd::Exit {
        code: Some(1),
        signal: None,
    }));
}

#[test]
fn a_reattach_after_a_lost_link_takes_back_the_lead_the_pane_held_and_shows_why_it_reconnects() {
    let mut fixture = Fixture::connected();
    let first = shown_as(&mut fixture, "leader");
    let nonce = lead_of(&first.command).nonce;
    assert_eq!(reclaim_of(&first.command), None, "a first attach takes back nothing");

    block_on(first.peer.end(ChannelEnd::Lost("the channel was reset".to_owned())));
    let reason = "the channel was reset".to_owned();
    assert_eq!(notice(&fixture), Some(PaneNotice::Reconnecting { reason }));
    let again = fixture.attach();
    let relead = lead_of(&again.command);
    assert!(!relead.claim, "a reclaim is no claim");
    assert_ne!(relead.nonce, nonce);
    assert_eq!(reclaim_of(&again.command), Some(nonce.clone()));
    assert_eq!(notice(&fixture), None, "the panel goes once the attach is up");

    // dropped again before it reported: it still takes back the lead it was taking
    block_on(again.peer.end(ChannelEnd::Lost("reset again".to_owned())));
    let third = fixture.attach();
    assert_eq!(reclaim_of(&third.command), Some(nonce));
}

#[test]
fn a_follower_that_loses_its_link_takes_no_lead_back() {
    let mut fixture = Fixture::connected();
    let first = shown_as(&mut fixture, "follower");
    block_on(first.peer.end(ChannelEnd::Lost("the channel was reset".to_owned())));
    let again = fixture.attach();
    assert_eq!(reclaim_of(&again.command), None);
}

#[test]
fn the_panes_the_phone_leads_reach_the_origin_as_its_lead_report() {
    let mut fixture = Fixture::connected();
    let mut stream = Stream::open(&mut fixture, &[LEAD_REPORT_KIND]);
    let report = |body: &Body| matches!(body, Body::LeadReport(_));
    let empty = Body::LeadReport(PresentationLeadReport { leaders: Vec::new() });
    assert_eq!(
        stream.until(report).last(),
        Some(&empty),
        "the hello's answer hears the empty set"
    );
    let opened = shown_as(&mut fixture, "leader");
    let sent = stream.until(report);
    assert_eq!(
        sent.last(),
        Some(&Body::LeadReport(PresentationLeadReport {
            leaders: vec![pane_uuid()]
        }))
    );

    let nonce = lead_of(&opened.command).nonce;
    send(&opened.peer, &role_title(&nonce, "follower", 2));
    assert_eq!(fixture.lead(), (Some(PaneRole::Follower), true));
    assert_eq!(stream.until(report).last(), Some(&empty));
}

#[test]
fn a_session_the_origin_ends_ahead_of_its_answer_closes_with_no_notice_and_no_listing() {
    let mut fixture = Fixture::connected_with(vec![listing(true)]);
    let mut stream = Stream::open(&mut fixture, &[ENDED_KIND]);
    let opened = shown_as(&mut fixture, "leader");

    exit_after_the_gone_guard(opened);
    stream.until(|body| *body == Body::Ping);
    // one chunk: the core closes the stream at `ended`, and a later chunk can find no reader
    stream.deliver_together([Body::Ended, Body::Ack]);

    fixture.next(|event| matches!(event, MobileEvent::SessionEnded { .. }).then_some(()));
    let ended = fixture.next(|event| match event {
        MobileEvent::PaneEnded { pane, end } if pane == reference() => Some(end),
        MobileEvent::Tree { .. } => panic!("no listing"),
        _ => None,
    });
    assert_eq!(ended, PaneEnd::Gone);
    std::thread::sleep(QUIET);
    let after: Vec<MobileEvent> = fixture.events.try_iter().collect();
    assert!(
        !after
            .iter()
            .any(|event| matches!(event, MobileEvent::PaneNotice { .. } | MobileEvent::Tree { .. })),
        "{after:?}"
    );
}

#[test]
fn a_session_gone_while_its_origin_answers_shows_the_ended_notice() {
    let mut fixture = Fixture::connected_with(vec![listing(true), listing(false)]);
    let mut stream = Stream::open(&mut fixture, &[ENDED_KIND]);
    let opened = shown_as(&mut fixture, "leader");

    exit_after_the_gone_guard(opened);
    stream.until(|body| *body == Body::Ping);
    stream.deliver(Body::Ack);

    fixture.next(|event| matches!(event, MobileEvent::Tree { .. }).then_some(()));
    let ended = fixture.next(|event| match event {
        MobileEvent::PaneEnded { pane, end } if pane == reference() => Some(end),
        _ => None,
    });
    assert_eq!(ended, PaneEnd::Gone);
    assert_eq!(notice(&fixture), Some(PaneNotice::Ended));
}

#[test]
fn a_pane_of_a_session_the_origin_already_ended_closes_with_no_notice_and_no_listing() {
    let mut fixture = Fixture::connected_with(vec![listing(true)]);
    let mut stream = Stream::open(&mut fixture, &[ENDED_KIND]);
    let opened = shown_as(&mut fixture, "leader");

    stream.deliver(Body::Ended);
    fixture.next(|event| matches!(event, MobileEvent::SessionEnded { .. }).then_some(()));
    exit_after_the_gone_guard(opened);

    let ended = fixture.next(|event| match event {
        MobileEvent::PaneEnded { pane, end } if pane == reference() => Some(end),
        MobileEvent::Tree { .. } => panic!("no listing"),
        _ => None,
    });
    assert_eq!(ended, PaneEnd::Gone);
    std::thread::sleep(QUIET);
    let after: Vec<MobileEvent> = fixture.events.try_iter().collect();
    assert!(
        !after
            .iter()
            .any(|event| matches!(event, MobileEvent::PaneNotice { .. } | MobileEvent::Tree { .. })),
        "{after:?}"
    );
}
