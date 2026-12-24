//! Upstream's `PendingOpenerClicksTests`: the book of clicks waiting for a snapshot, on a clock the test moves.

use super::*;
use crate::keymap::{ShippedDefaults, parse_keymap};

const CONNECTION: u64 = 7;

struct Book {
    pending: PendingOpenerClicks,
    now: Instant,
    session: Uuid,
}

fn rules(text: &str) -> Vec<FileOpener> {
    let (keymap, diagnostics) = parse_keymap(text, &ShippedDefaults::upstream());
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    keymap.openers().to_vec()
}

fn snapshot(click: Uuid, name: &str) -> PresentationLinkSnapshot {
    PresentationLinkSnapshot {
        click,
        token: "tok".to_owned(),
        name: name.to_owned(),
        size: 1,
    }
}

impl Book {
    fn new() -> Self {
        Self {
            pending: PendingOpenerClicks::default(),
            now: Instant::now(),
            session: Uuid::new_v4(),
        }
    }

    fn owner(&self) -> SurfaceOwner {
        SurfaceOwner::Pane {
            session: self.session,
            token: "L".to_owned(),
        }
    }

    fn record_on(&mut self, raw: &str, connection: u64, rules: &[FileOpener]) -> Option<Uuid> {
        let owner = self.owner();
        self.pending.record(raw, connection, rules, owner, self.now)
    }

    fn record(&mut self, raw: &str, rules: &[FileOpener]) -> Option<Uuid> {
        self.record_on(raw, CONNECTION, rules)
    }

    fn accept_on(&mut self, snapshot: &PresentationLinkSnapshot, connection: u64, session: Uuid) -> Option<FileOpener> {
        self.pending
            .accept(snapshot, connection, session, self.now)
            .map(|(_, rule)| rule)
    }

    fn accept(&mut self, snapshot: &PresentationLinkSnapshot) -> Option<FileOpener> {
        self.accept_on(snapshot, CONNECTION, self.session)
    }
}

/// Upstream's `aClickNoRuleCouldTakeIsNotRecorded`.
#[test]
fn a_click_no_rule_could_take_is_not_recorded() {
    let mut book = Book::new();
    let md = rules("open *.md view");
    assert_eq!(book.record("src/main.go", &md), None);
    assert_eq!(book.record("https://example.com/a.md", &md), None);
    assert!(book.pending.is_empty());
}

/// Upstream's `aRecordedClickSendsOnlyTheSelectorsItsCandidatesMatch`.
#[test]
fn a_recorded_click_sends_only_the_selectors_its_candidates_match() {
    let mut book = Book::new();
    let set = rules("open *.md,Makefile view-make\nopen *.go view-go\n");
    let click = book.record("src/Makefile:3", &set).unwrap();
    assert_eq!(book.pending.selectors(click), ["Makefile"]);
}

/// Upstream's `theResolvedNamePicksItsRuleFromTheClickTimeRules`.
#[test]
fn the_resolved_name_picks_its_rule_from_the_click_time_rules() {
    let mut book = Book::new();
    let set = rules("open *.swift view-swift\nopen file.swift view-one\nopen Makefile view-make\n");
    let make = book.record("src/Makefile:3", &set).unwrap();
    let one = book.record("src/file.swift:3", &set).unwrap();
    let command = |rule: Option<FileOpener>| rule.map(|rule| rule.command.command);
    assert_eq!(
        command(book.accept(&snapshot(make, "Makefile"))).as_deref(),
        Some("view-make")
    );
    assert_eq!(
        command(book.accept(&snapshot(one, "file.swift"))).as_deref(),
        Some("view-one")
    );
}

/// Upstream's `aSnapshotIsTakenOnceAndOnlyForItsOwnConnectionSessionAndCandidates`.
#[test]
fn a_snapshot_is_taken_once_and_only_for_its_own_connection_session_and_candidates() {
    let mut book = Book::new();
    let click = book.record("/srv/notes.md", &rules("open *.md view")).unwrap();
    let session = book.session;
    assert!(book.accept(&snapshot(Uuid::new_v4(), "notes.md")).is_none());
    assert!(
        book.accept_on(&snapshot(click, "notes.md"), CONNECTION + 1, session)
            .is_none()
    );
    assert!(
        book.accept_on(&snapshot(click, "notes.md"), CONNECTION, Uuid::new_v4())
            .is_none()
    );
    assert!(book.accept(&snapshot(click, "other.md")).is_none());
    let (entry, _) = book
        .pending
        .accept(&snapshot(click, "notes.md"), CONNECTION, session, book.now)
        .unwrap();
    assert_eq!(entry.click, click);
    assert!(entry.in_flight());
    assert!(book.accept(&snapshot(click, "notes.md")).is_none());
    assert!(book.pending.contains(click));
}

/// The line the viewer typed goes with the name the origin found without the suffix; the wire carries no line.
#[test]
fn an_accepted_click_carries_the_line_its_spelling_gave_the_offered_name() {
    for (raw, name, line) in [
        ("./notes.md:12", "notes.md", Some(12)),
        ("./notes.md:12:3", "notes.md", Some(12)),
        ("./notes.md", "notes.md", None),
    ] {
        let mut book = Book::new();
        let click = book.record(raw, &rules("open *.md view")).unwrap();
        let session = book.session;
        let (entry, _) = book
            .pending
            .accept(&snapshot(click, name), CONNECTION, session, book.now)
            .unwrap();
        assert_eq!(entry.line, line, "{raw} as {name}");
        assert_eq!(book.pending.retire(click).unwrap().line, line, "{raw} as {name}");
    }
}

/// Upstream's `anOfferArrivingAfterTheClaimWindowIsRejectedAndTheEntryDropped`.
#[test]
fn an_offer_arriving_after_the_claim_window_is_rejected_and_the_entry_dropped() {
    let mut book = Book::new();
    let click = book.record("/srv/notes.md", &rules("open *.md view")).unwrap();
    book.now += WINDOW + Duration::from_secs(1);
    assert!(book.accept(&snapshot(click, "notes.md")).is_none());
    assert!(!book.pending.contains(click));
    assert!(book.pending.is_empty());
}

/// Upstream's `expiryLeavesAClickWhoseTransferIsInFlight`.
#[test]
fn expiry_leaves_a_click_whose_transfer_is_in_flight() {
    let mut book = Book::new();
    let click = book.record("/srv/notes.md", &rules("open *.md view")).unwrap();
    assert!(book.accept(&snapshot(click, "notes.md")).is_some());
    book.now += WINDOW + Duration::from_secs(1);
    book.pending.expire(book.now);
    assert!(book.pending.contains(click));
}

/// Upstream's `anOfferOverItsPagesCapIsNotAccepted`.
#[test]
fn an_offer_over_its_pages_cap_is_not_accepted() {
    let mut book = Book::new();
    let click = book.record("/srv/notes.md", &rules("open *.md view")).unwrap();
    let big = PresentationLinkSnapshot {
        size: i64::try_from(crate::html::markdown_page::MAX_BYTES).unwrap() + 1,
        ..snapshot(click, "notes.md")
    };
    assert!(book.accept(&big).is_none());
    assert!(book.accept(&snapshot(click, "notes.md")).is_some());
}

/// Upstream's `aTransferPastTheReadDeadlineIsOverdueAndAPendingClickNever`.
#[test]
fn a_transfer_past_the_read_deadline_is_overdue_and_a_pending_click_never() {
    let mut book = Book::new();
    let md = rules("open *.md view");
    let pending = book.record("/srv/a.md", &md).unwrap();
    let in_flight = book.record("/srv/b.md", &md).unwrap();
    assert!(book.accept(&snapshot(in_flight, "b.md")).is_some());
    book.now += READ_DEADLINE;
    assert!(book.pending.overdue(book.now).is_empty());
    book.now += Duration::from_secs(1);
    book.pending.expire(book.now);
    assert_eq!(book.pending.overdue(book.now), [in_flight]);
    assert!(book.pending.contains(in_flight));
    assert!(!book.pending.contains(pending));
}

/// Upstream's `aRefusalOrTheSpawnRetiresTheClick`.
#[test]
fn a_refusal_or_the_spawn_retires_the_click() {
    let mut book = Book::new();
    let md = rules("open *.md view");
    let refused = book.record("/srv/a.md", &md).unwrap();
    let spawned = book.record("/srv/b.md", &md).unwrap();
    assert!(book.accept(&snapshot(spawned, "b.md")).is_some());
    assert!(book.pending.retire(refused).is_some());
    assert!(book.pending.retire(spawned).is_some());
    assert!(book.accept(&snapshot(refused, "a.md")).is_none());
    assert!(!book.pending.contains(spawned));
    assert!(book.pending.retire(spawned).is_none());
}

/// Upstream's `teardownRetiresEveryClickOfThatConnectionOnly`.
#[test]
fn teardown_retires_every_click_of_that_connection_only() {
    let mut book = Book::new();
    let md = rules("open *.md view");
    let pending = book.record("/srv/a.md", &md).unwrap();
    let in_flight = book.record("/srv/b.md", &md).unwrap();
    assert!(book.accept(&snapshot(in_flight, "b.md")).is_some());
    let other = book.record_on("/srv/c.md", CONNECTION + 1, &md).unwrap();
    let removed = book.pending.teardown(CONNECTION);
    let mut clicks: Vec<Uuid> = removed.iter().map(|entry| entry.click).collect();
    clicks.sort();
    let mut expected = vec![pending, in_flight];
    expected.sort();
    assert_eq!(clicks, expected);
    assert!(
        removed
            .iter()
            .any(|entry| entry.click == in_flight && entry.in_flight())
    );
    assert!(book.accept(&snapshot(pending, "a.md")).is_none());
    assert!(!book.pending.contains(in_flight));
    assert!(book.pending.retire(other).is_some());
}
