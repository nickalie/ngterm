//! The progress that a program reports in the bytes of its shown pane (OSC 9;4), beside the origin's frames.

use futures_lite::future::block_on;
use ngterm_core::remote::frames::{
    self, Body, PresentationFrame, PresentationHello, PresentationMode, PresentationProgress, PresentationSnapshot,
};
use ngterm_core::remote::ssh::present_tail;

use super::pane_tests::{Fixture, MACHINE, PANE, QUIET, SESSION, lead_of, pane_uuid, role_title, send};
use crate::api::MobileEvent;
use crate::transport::fake::Opened;
use crate::transport::{ChannelEnd, ChannelPeer};

type Shown = Option<(String, Option<u32>)>;

#[expect(clippy::unnecessary_wraps, reason = "compared with what an event showed")]
fn shown(state: &str, percent: Option<u32>) -> Shown {
    Some((state.to_owned(), percent))
}

/// What a resync's snapshot starts with (`ngterm-session`'s `RESYNC_RESET`), then the screen it restores.
const RESYNC: &[u8] = b"\x18\x1bc\x1b[3J\x1b]104\x1b\\\x1b]110\x1b\\\x1b]111\x1b\\\x1b]112\x1b\\building\r\n$ ";

struct Stream {
    peer: ChannelPeer,
    rev: i64,
}

impl Stream {
    fn send(&mut self, body: Body) {
        self.rev += 1;
        let frame = PresentationFrame {
            generation: 1,
            rev: self.rev,
            body,
        };
        send(&self.peer, &frames::encode(&frame).unwrap());
    }
}

fn is_stream(opened: &Opened) -> bool {
    opened.command == present_tail(ngterm_core::remote::origin::OriginShell::Posix, SESSION).unwrap()
}

fn report(state: Option<&str>, percent: Option<i64>, remaining: f64) -> PresentationProgress {
    PresentationProgress {
        pane: pane_uuid(),
        state: state.map(str::to_owned),
        percent,
        remaining,
    }
}

/// The session's next stream, answered with a snapshot holding `progress`.
fn stream(fixture: &mut Fixture, progress: Vec<PresentationProgress>) -> Stream {
    let mut stream = Stream {
        peer: fixture.opened(is_stream).peer,
        rev: 0,
    };
    stream.send(Body::Hello(PresentationHello {
        version: frames::VERSION,
        kinds: Vec::new(),
        mode: PresentationMode::Mirror,
        device: None,
    }));
    stream.send(Body::Snapshot(PresentationSnapshot {
        progress: Some(progress),
        ..PresentationSnapshot::default()
    }));
    stream
}

/// The session attached and its pane shown, with the snapshot's `progress`.
fn attached(progress: Vec<PresentationProgress>) -> (Fixture, Stream, Opened) {
    let mut fixture = Fixture::connected();
    block_on(fixture.core.attach_session(MACHINE.to_owned(), SESSION.to_owned())).unwrap();
    let stream = stream(&mut fixture, progress);
    fixture.show();
    let pane = fixture.attach();
    (fixture, stream, pane)
}

fn of(event: MobileEvent) -> Option<Shown> {
    match event {
        MobileEvent::PaneProgress { pane_id, progress, .. } => {
            assert_eq!(pane_id, PANE);
            Some(progress.map(|progress| (progress.state, progress.percent)))
        }
        _ => None,
    }
}

fn next(fixture: &Fixture) -> Shown {
    fixture.next(of)
}

fn quiet(fixture: &Fixture) -> Vec<Shown> {
    fixture.quiet().into_iter().filter_map(of).collect()
}

#[test]
fn a_program_that_starts_after_the_attach_shows_its_progress_until_it_clears_it() {
    let (fixture, _stream, pane) = attached(Vec::new());

    send(&pane.peer, b"\x1b]9;4;1;34\x07");
    assert_eq!(next(&fixture), shown("set", Some(34)));
    send(&pane.peer, b"\x1b]9;4;3\x07");
    assert_eq!(next(&fixture), shown("indeterminate", None));
    send(&pane.peer, b"\x1b]9;4;4;60\x07");
    assert_eq!(next(&fixture), shown("pause", Some(60)));
    send(&pane.peer, b"\x1b]9;4;2;60\x07");
    assert_eq!(next(&fixture), shown("error", Some(60)));
    send(&pane.peer, b"\x1b]9;4;0\x07");
    assert_eq!(next(&fixture), None);
    send(&pane.peer, b"\x1b]9;4;0\x07");
    assert!(
        quiet(&fixture).is_empty(),
        "a clear of a pane that shows none says nothing"
    );
}

#[test]
fn a_program_moves_on_the_progress_that_the_snapshot_told() {
    let (fixture, mut stream, pane) = attached(vec![report(Some("set"), Some(34), 15.0)]);
    assert_eq!(next(&fixture), shown("set", Some(34)));

    std::thread::sleep(QUIET);
    send(&pane.peer, b"\x1b]9;4;1;82\x07");
    assert_eq!(next(&fixture), shown("set", Some(82)));

    stream.send(Body::Progress(report(Some("pause"), Some(82), 15.0)));
    assert_eq!(
        next(&fixture),
        shown("pause", Some(82)),
        "the origin's write and the program share one report"
    );
    send(&pane.peer, b"\x1b]9;4;0\x07");
    assert_eq!(next(&fixture), None);
}

#[test]
fn the_last_percent_of_a_burst_shows() {
    let (fixture, _stream, pane) = attached(Vec::new());
    let burst: Vec<u8> = (1..=99)
        .flat_map(|percent| format!("\x1b]9;4;1;{percent}\x07").into_bytes())
        .collect();
    send(&pane.peer, &burst);

    let mut told = 1;
    while next(&fixture) != shown("set", Some(99)) {
        told += 1;
    }
    assert!(told < 50, "a burst is not told report by report: {told}");
}

#[test]
fn a_replay_of_the_screen_shows_no_old_progress() {
    let (fixture, _stream, pane) = attached(Vec::new());
    send(&pane.peer, b"\x1b]9;4;1;34\x07");
    assert_eq!(next(&fixture), shown("set", Some(34)));

    send(&pane.peer, RESYNC);
    assert_eq!(next(&fixture), None, "the terminal starts over");
    assert!(quiet(&fixture).is_empty());
    send(&pane.peer, b"\x1b]9;4;1;35\x07");
    assert_eq!(next(&fixture), shown("set", Some(35)));
}

#[test]
fn a_lost_link_ends_the_progress_and_the_attach_after_it_brings_none_back() {
    let (mut fixture, _stream, pane) = attached(Vec::new());
    send(&pane.peer, b"\x1b]9;4;1;34\x07");
    assert_eq!(next(&fixture), shown("set", Some(34)));

    fixture.transport.drop_connections(MACHINE);
    assert_eq!(next(&fixture), None);

    let _stream = stream(&mut fixture, Vec::new());
    let again = fixture.attach();
    send(&again.peer, b"building\r\n$ ");
    assert!(quiet(&fixture).is_empty());
    send(&again.peer, b"\x1b]9;4;1;50\x07");
    assert_eq!(next(&fixture), shown("set", Some(50)));
}

#[test]
fn a_takeover_and_the_attach_after_the_leader_left_end_the_progress() {
    let (mut fixture, _stream, first) = attached(vec![report(Some("set"), Some(80), 600.0)]);
    assert_eq!(next(&fixture), shown("set", Some(80)));

    fixture
        .core
        .take_lead(MACHINE.to_owned(), SESSION.to_owned(), PANE.to_owned())
        .unwrap();
    assert_eq!(next(&fixture), None, "the end of the work can be lost between the two");
    // the old channel can already be closed
    let _ = block_on(first.peer.data(b"\x1b]9;4;1;81\x07".to_vec()));
    let second = fixture.attach();
    assert!(quiet(&fixture).is_empty(), "the old attach says nothing more");

    send(&second.peer, b"\x1b]9;4;1;90\x07");
    assert_eq!(next(&fixture), shown("set", Some(90)));
    let nonce = lead_of(&second.command).nonce;
    send(&second.peer, &role_title(&nonce, "leader", 1));
    send(&second.peer, &role_title(&nonce, "unowned", 2));
    assert_eq!(next(&fixture), None);
}

#[test]
fn the_first_attach_keeps_the_progress_that_the_snapshot_told() {
    let (fixture, _stream, _pane) = attached(vec![report(Some("set"), Some(34), 15.0)]);
    assert_eq!(next(&fixture), shown("set", Some(34)));
    assert!(quiet(&fixture).is_empty());
}

#[test]
fn an_attach_that_ends_alone_ends_its_panes_progress() {
    for end in [
        ChannelEnd::Lost("gone".to_owned()),
        ChannelEnd::Exit {
            code: Some(0),
            signal: None,
        },
    ] {
        let (fixture, _stream, pane) = attached(Vec::new());
        send(&pane.peer, b"\x1b]9;4;1;34\x07");
        assert_eq!(next(&fixture), shown("set", Some(34)));
        block_on(pane.peer.end(end));
        assert_eq!(next(&fixture), None);
    }
}

#[test]
fn a_hidden_pane_shows_no_progress_and_a_detached_session_says_nothing_more() {
    let (fixture, _stream, pane) = attached(Vec::new());
    send(&pane.peer, b"\x1b]9;4;1;34\x07");
    assert_eq!(next(&fixture), shown("set", Some(34)));
    fixture
        .core
        .hide_pane(MACHINE.to_owned(), SESSION.to_owned(), PANE.to_owned())
        .unwrap();
    assert_eq!(next(&fixture), None);

    let (fixture, _stream, pane) = attached(Vec::new());
    send(&pane.peer, b"\x1b]9;4;1;34\x07");
    assert_eq!(next(&fixture), shown("set", Some(34)));
    fixture
        .core
        .detach_session(MACHINE.to_owned(), SESSION.to_owned())
        .unwrap();
    assert!(quiet(&fixture).is_empty());
}
