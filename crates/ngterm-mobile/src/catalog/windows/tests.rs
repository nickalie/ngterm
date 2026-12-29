//! The feed of a desktop's windows (upstream's `MacFeedTests.swift`).

use ngterm_core::catalog::frames::{CatalogChange, CatalogSnapshot};

use super::*;
use crate::catalog::tests::{EPOCH, id, snapshot, terminal, versions, workspace};

const ONE: u128 = 0xA1;
const TWO: u128 = 0xA2;

fn list(windows: &[(u128, &str)]) -> CatalogFrame {
    CatalogFrame::Windows(
        windows
            .iter()
            .map(|(window, name)| CatalogWindowEntry {
                id: id(*window),
                name: (*name).to_owned(),
            })
            .collect(),
    )
}

fn hello() -> CatalogFrame {
    CatalogFrame::Hello(CatalogHello {
        version: 1,
        epoch: Some(EPOCH.to_owned()),
        versions: Some(versions()),
        ..CatalogHello::default()
    })
}

fn catalog(session: u128, name: &str) -> CatalogSnapshot {
    snapshot(1, vec![workspace(9, "work", vec![terminal(session, name, None)])])
}

fn refused(r#final: bool) -> CatalogFrame {
    CatalogFrame::Refused {
        reason: "the window is closed".to_owned(),
        r#final,
    }
}

struct Harness {
    feed: WindowFeed,
    now: Instant,
}

impl Harness {
    fn new() -> Self {
        let mut feed = WindowFeed::new("desk");
        feed.subscribing();
        Self {
            feed,
            now: Instant::now(),
        }
    }

    fn take(&mut self, frame: CatalogFrame) -> Step {
        self.feed.receive(frame, self.now)
    }

    fn window(&mut self, window: u128, frame: CatalogFrame) -> Step {
        self.take(wrapped(id(window), frame))
    }

    /// Answers the ask of `window` with a catalog of the one session `session`.
    fn serve(&mut self, window: u128, session: u128, name: &str) -> Step {
        assert!(self.window(window, hello()).send.is_empty());
        self.window(window, CatalogFrame::Snapshot(catalog(session, name)))
    }

    fn names(&self) -> Vec<String> {
        self.feed
            .windows()
            .iter()
            .filter_map(|window| self.feed.mirror(window.id)?.catalog())
            .flat_map(|catalog| &catalog.workspaces)
            .flat_map(|workspace| &workspace.sessions)
            .map(|session| session.fields.name.clone())
            .collect()
    }
}

/// The windows that `step` asks for.
fn asked(step: &Step) -> Vec<Uuid> {
    step.send
        .iter()
        .filter_map(|frame| match frame {
            CatalogFrame::Window { window, frame } if matches!(**frame, CatalogFrame::Hello(_)) => Some(*window),
            _ => None,
        })
        .collect()
}

#[test]
fn the_windows_are_asked_for_one_at_a_time_in_their_order() {
    let mut desk = Harness::new();
    assert_eq!(desk.take(hello()), Step::default());
    let step = desk.take(list(&[(TWO, "two"), (ONE, "one")]));
    assert_eq!(asked(&step), [id(TWO)]);
    assert!(!step.followed, "the window list alone brings no catalog");
    let step = desk.serve(TWO, 2, "api");
    assert!(step.moved && step.followed);
    assert_eq!(asked(&step), [id(ONE)], "the next window, after the first came");
    assert!(asked(&desk.serve(ONE, 1, "main")).is_empty());
    assert_eq!(desk.names(), ["api", "main"]);
    assert_eq!(*desk.feed.state(), CatalogState::Connected);
}

#[test]
fn an_ask_wants_the_page_rows_and_the_activity_of_its_window() {
    let CatalogFrame::Hello(first) = WindowFeed::hello() else {
        panic!("a hello")
    };
    assert_eq!((first.windows, first.activity), (Some(true), Some(true)));
    let step = Harness::new().take(list(&[(ONE, "one")]));
    let CatalogFrame::Window { frame, .. } = &step.send[0] else {
        panic!("a wrapped frame")
    };
    let CatalogFrame::Hello(ask) = &**frame else {
        panic!("a hello")
    };
    assert_eq!(
        (ask.page_rows, ask.activity, ask.windows),
        (Some(true), Some(true), None)
    );
}

#[test]
fn a_change_of_one_window_moves_its_rows_and_a_ping_is_acked_in_its_wrapper() {
    let mut desk = Harness::new();
    desk.take(list(&[(ONE, "one")]));
    desk.serve(ONE, 1, "main");
    let mut fields = terminal(1, "build", None).fields;
    fields.cwd = "/new".to_owned();
    let delta = CatalogFrame::Delta {
        epoch: EPOCH.to_owned(),
        rev: 2,
        change: CatalogChange::SessionChanged(fields),
    };
    assert!(desk.window(ONE, delta).moved);
    assert_eq!(desk.names(), ["build"]);
    assert_eq!(
        desk.window(ONE, CatalogFrame::Ping).send,
        [wrapped(id(ONE), CatalogFrame::Ack)]
    );
    assert_eq!(desk.take(CatalogFrame::Ping).send, [CatalogFrame::Ack]);
}

/// Upstream's `aWindowWhoseCatalogCannotBeFollowedIsGivenUpAndTheOthersStillLoad`.
#[test]
fn a_window_whose_catalog_cannot_be_followed_is_given_up_and_the_others_still_load() {
    let mut desk = Harness::new();
    desk.take(list(&[(ONE, "one"), (TWO, "two")]));
    let bad = CatalogFrame::Chunk {
        index: 5,
        data: "?".to_owned(),
    };
    for _ in 0..REREADS {
        desk.window(ONE, hello());
        assert_eq!(asked(&desk.window(ONE, bad.clone())), [id(ONE)], "asked again");
    }
    desk.window(ONE, hello());
    let step = desk.window(ONE, bad.clone());
    assert_eq!(asked(&step), [id(TWO)], "given up, and the next one is asked for");
    assert!(step.end.is_none() && !step.followed);
    assert_eq!(desk.window(ONE, bad), Step::default(), "its late frames move nothing");
    let mirror = desk.feed.mirror(id(ONE)).unwrap();
    let CatalogState::Refused { reason } = mirror.state() else {
        panic!("{:?}", mirror.state())
    };
    assert!(reason.contains("one"), "{reason}");
    desk.serve(TWO, 2, "api");
    assert_eq!(desk.names(), ["api"]);
    assert_eq!(
        desk.window(ONE, CatalogFrame::Ping).send,
        [wrapped(id(ONE), CatalogFrame::Ack)],
        "the desktop still serves it, and would close the stream"
    );
    let step = desk.take(list(&[(ONE, "one"), (TWO, "two")]));
    assert_eq!(asked(&step), [id(ONE)], "the next window list asks for it again");
    desk.serve(ONE, 1, "main");
    assert_eq!(desk.names(), ["main", "api"]);
}

#[test]
fn the_frames_before_the_newest_asks_hello_are_dropped() {
    let mut desk = Harness::new();
    desk.take(list(&[(ONE, "one")]));
    let early = desk.window(ONE, CatalogFrame::Snapshot(catalog(1, "early")));
    assert_eq!(early, Step::default());
    desk.serve(ONE, 1, "main");
    assert_eq!(desk.names(), ["main"]);
}

#[test]
fn a_window_that_closes_goes_and_a_new_one_is_asked_for() {
    let mut desk = Harness::new();
    desk.take(list(&[(ONE, "one")]));
    desk.serve(ONE, 1, "main");
    let step = desk.take(list(&[(TWO, "two")]));
    assert!(step.moved);
    assert_eq!(asked(&step), [id(TWO)]);
    assert!(desk.names().is_empty());
    assert!(desk.feed.session(&id(1).to_string()).is_none());
    // one that closes while it is asked for lets the next one through
    let step = desk.take(list(&[(ONE, "one")]));
    assert_eq!(asked(&step), [id(ONE)]);
    assert_eq!(desk.window(TWO, hello()), Step::default(), "a window not listed");
}

#[test]
fn a_window_refused_as_closed_is_asked_for_again_after_a_delay() {
    let mut desk = Harness::new();
    desk.take(list(&[(ONE, "one"), (TWO, "two")]));
    assert_eq!(asked(&desk.window(ONE, refused(false))), [id(TWO)]);
    desk.serve(TWO, 2, "api");
    let due = desk.feed.next_retry().expect("a retry");
    assert_eq!(due, desk.now + retry_delay(0));
    assert!(desk.feed.retry_due(desk.now).is_empty(), "not yet");
    let asks = desk.feed.retry_due(due);
    assert_eq!(asks.len(), 1);
    assert_eq!(desk.feed.next_retry(), None);
    desk.serve(ONE, 1, "main");
    assert_eq!(desk.names(), ["main", "api"]);
}

#[test]
fn a_window_refused_for_good_leaves_its_rows_to_the_listing() {
    let mut desk = Harness::new();
    desk.take(list(&[(ONE, "one"), (TWO, "two")]));
    let step = desk.window(ONE, refused(true));
    assert!(step.moved && step.end.is_none());
    assert_eq!(asked(&step), [id(TWO)]);
    assert!(desk.feed.mirror(id(ONE)).unwrap().catalog().is_none());
    // a new stream asks for it again
    desk.feed.subscribing();
    assert_eq!(asked(&desk.take(list(&[(ONE, "one"), (TWO, "two")]))), [id(ONE)]);
    desk.serve(ONE, 1, "main");
    assert_eq!(desk.names(), ["main"]);
}

#[test]
fn a_lost_stream_keeps_the_rows_and_the_next_one_asks_afresh() {
    let mut desk = Harness::new();
    desk.take(list(&[(ONE, "one")]));
    desk.serve(ONE, 1, "main");
    desk.feed.lost("gone");
    assert_eq!(desk.names(), ["main"]);
    let mirror = desk.feed.mirror(id(ONE)).unwrap();
    assert_ne!(*mirror.state(), CatalogState::Connected, "stale");
    desk.feed.subscribing();
    assert_eq!(desk.names(), ["main"]);
    assert_eq!(asked(&desk.take(list(&[(ONE, "one")]))), [id(ONE)]);
    desk.serve(ONE, 1, "fresh");
    assert_eq!(desk.names(), ["fresh"]);
}

#[test]
fn the_desktops_refusal_ends_the_stream_for_a_retry_or_for_good() {
    let reason = "the window is closed".to_owned();
    assert_eq!(Harness::new().take(refused(false)).end, Some(End::Lost(reason.clone())));
    assert_eq!(Harness::new().take(refused(true)).end, Some(End::Refused(reason)));
    let old = CatalogFrame::Hello(CatalogHello::default());
    assert!(matches!(Harness::new().take(old).end, Some(End::Refused(_))));
    let mut desk = Harness::new();
    desk.take(list(&[(ONE, "one")]));
    desk.serve(ONE, 1, "main");
    desk.feed.refuse("no".to_owned());
    assert!(desk.names().is_empty() && desk.feed.windows().is_empty());
}

#[test]
fn a_plain_commands_change_shows_until_the_stream_brings_it() {
    let mut desk = Harness::new();
    desk.take(list(&[(ONE, "one")]));
    desk.serve(ONE, 1, "main");
    let main = id(1).to_string();
    desk.feed.rename(&main, "build");
    assert_eq!(desk.names(), ["build"]);
    desk.feed.add(&main);
    assert!(desk.feed.added().is_empty(), "a catalog holds it");
    desk.feed.add("NEW");
    assert_eq!(desk.feed.added(), ["NEW"]);
    desk.feed.forget("new");
    desk.feed.forget(&main);
    assert!(desk.feed.added().is_empty() && desk.names().is_empty());
    assert_eq!(desk.feed.sessions().count(), 0);
}
