//! What the exit of a shown pane's attach means, over the whole core: the origin's `live list` decides, and until it
//! tells, the app hears of no end.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use futures_lite::future::block_on;
use ngterm_core::live::daemon_name;
use ngterm_core::remote::ended_rows::{READS, UNANSWERED_PAUSE};
use ngterm_core::remote::frames::{
    self, Body, PresentationFrame, PresentationHello, PresentationMode, PresentationRespawns, PresentationSnapshot,
};
use ngterm_core::remote::origin::OriginShell;
use ngterm_core::remote::origin_replies::PAUSE;
use ngterm_core::remote::reconnect::SETTLE;
use ngterm_core::remote::ssh::{SESSION_GONE, present_tail, tree_tail};
use tokio::sync::oneshot;
use uuid::Uuid;

use super::Command;
use super::lead_tests::{reclaim_of, shown_as};
use super::pane_tests::{
    Fixture, LIVE_LIST, MACHINE, PANE, SESSION, SIZE, WAIT, daemon, lead_of, listing, reference, role_title, send,
};
use super::presentation_tests::{Actor, local, settle};
use crate::api::MobileEvent;
use crate::pane::{PaneEnd, PaneNotice, PaneRole};
use crate::presentation::CONNECTION_DOWN;
use crate::transport::ChannelEnd;
use crate::transport::fake::{Opened, Script};

/// The origin's `live list`, `complete` or not, with `entries` of (daemon, observation, session).
fn inventory(complete: bool, entries: &[(&str, &str, &str)]) -> Script {
    let entries: Vec<_> = entries
        .iter()
        .map(|(daemon, observation, session)| {
            let mut entry = serde_json::json!({
                "daemon": daemon, "state": "claimed", "observation": observation, "sessionID": session,
            });
            if *observation == "running" {
                entry["leaderPID"] = 4242.into();
            }
            entry
        })
        .collect();
    let restore = serde_json::json!({
        "configured": "live", "requestedAtLaunch": "live", "active": "live", "restartRequired": false,
    });
    let live = serde_json::json!({"restore": restore, "inventoryComplete": complete, "entries": entries});
    Script::ok(&serde_json::json!({"ok": true, "result": {"live": live}}).to_string())
}

fn pane_is(observation: &str) -> Script {
    inventory(true, &[(&daemon(), observation, SESSION)])
}

/// The origin's app refuses, as while it restarts.
fn refusal() -> Script {
    Script::failing(1, "cannot connect to ngterm\r\n")
}

/// A fixture whose origin answers `live list` with `answers` in turn.
fn fixture(answers: Vec<Script>) -> Fixture {
    let fixture = Fixture::connected();
    fixture.transport.script_sequence(&LIVE_LIST, answers);
    fixture
}

fn exit(opened: Opened, code: u32) {
    block_on(opened.peer.end(ChannelEnd::Exit {
        code: Some(code),
        signal: None,
    }));
}

fn reads(fixture: &Fixture) -> usize {
    let execs = fixture.transport.execs();
    execs.iter().filter(|exec| exec.command == *LIVE_LIST).count()
}

/// Every end and panel the app was told of since the last look.
fn told(fixture: &Fixture) -> Vec<MobileEvent> {
    let events = fixture.quiet();
    events
        .into_iter()
        .filter(|event| matches!(event, MobileEvent::PaneEnded { .. } | MobileEvent::PaneNotice { .. }))
        .collect()
}

const EXITED_1: PaneEnd = PaneEnd::Exited {
    code: Some(1),
    signal: None,
};

fn pane_end(fixture: &Fixture) -> PaneEnd {
    fixture.next(|event| match event {
        MobileEvent::PaneEnded { end, .. } => Some(end),
        _ => None,
    })
}

fn panel(fixture: &Fixture) -> Option<PaneNotice> {
    fixture.next(|event| match event {
        MobileEvent::PaneNotice { pane, notice } if pane == reference() => Some(notice),
        _ => None,
    })
}

/// The session's presentation stream, connected to an origin that counts `generation` respawns of the pane.
fn stream(fixture: &mut Fixture, generation: i64) -> Opened {
    block_on(fixture.core.attach_session(MACHINE.to_owned(), SESSION.to_owned())).unwrap();
    let stream = fixture.opened(|opened| opened.command == present_tail(OriginShell::Posix, SESSION).unwrap());
    let hello = Body::Hello(PresentationHello {
        version: frames::VERSION,
        kinds: Vec::new(),
        mode: PresentationMode::Mirror,
    });
    let snapshot = Body::Snapshot(PresentationSnapshot {
        respawns: Some(counts(generation)),
        ..PresentationSnapshot::default()
    });
    send(&stream.peer, &frame(1, hello));
    send(&stream.peer, &frame(2, snapshot));
    stream
}

fn counts(generation: i64) -> PresentationRespawns {
    PresentationRespawns {
        epoch: "e1".to_owned(),
        generations: BTreeMap::from([(daemon(), generation)]),
    }
}

fn frame(rev: i64, body: Body) -> Vec<u8> {
    frames::encode(&PresentationFrame {
        generation: 1,
        rev,
        body,
    })
    .unwrap()
}

#[test]
fn a_pane_its_origin_restarted_without_a_word_attaches_again_and_never_shows_an_end() {
    // the old program ended and the new one is not there yet at the first read
    let mut fixture = fixture(vec![pane_is("absent"), pane_is("running")]);
    let pane = fixture.show();
    let first = fixture.attach();
    fixture.attached();
    let old = pane.terminal().unwrap();

    exit(first, 1);
    let again = fixture.attach();
    assert!(!lead_of(&again.command).claim, "attach-only");
    assert!(told(&fixture).is_empty(), "the app heard of an end");
    assert!(
        !std::sync::Arc::ptr_eq(&old, &pane.terminal().unwrap()),
        "a fresh terminal"
    );
    assert_eq!(reads(&fixture), 2);
}

#[test]
fn a_restarted_pane_takes_back_the_lead_it_had_also_when_it_restarts_again_before_its_role_came() {
    let mut fixture = fixture(vec![pane_is("running")]);
    let first = shown_as(&mut fixture, "leader");
    let led = lead_of(&first.command).nonce;

    exit(first, 1);
    let second = fixture.attach();
    assert_eq!(reclaim_of(&second.command), Some(led.clone()));
    assert!(
        !lead_of(&second.command).claim,
        "a lead somebody uses since is not taken"
    );

    exit(second, 1);
    let third = fixture.attach();
    assert_eq!(reclaim_of(&third.command), Some(led), "after the wait too");
}

#[test]
fn a_pane_whose_restart_the_origin_announces_takes_back_the_lead_it_had() {
    for announced_first in [false, true] {
        let listed = if announced_first { "running" } else { "absent" };
        let mut fixture = fixture(vec![pane_is(listed)]);
        let stream = stream(&mut fixture, 0);
        let first = shown_as(&mut fixture, "leader");
        let led = lead_of(&first.command).nonce;
        let announce = || send(&stream.peer, &frame(3, Body::Respawn(counts(1))));
        if announced_first {
            announce();
            fixture.quiet();
            exit(first, 1);
        } else {
            exit(first, 1);
            assert!(!fixture.attaches_soon());
            fixture.transport.script(&LIVE_LIST, pane_is("running"));
            announce();
        }
        let again = fixture.attach();
        assert_eq!(
            reclaim_of(&again.command),
            Some(led),
            "announced first: {announced_first}"
        );
        assert!(!lead_of(&again.command).claim);
    }
}

#[test]
fn a_restart_announced_after_the_pane_followed_it_starts_no_attach_ahead_of_the_next_program() {
    let mut fixture = fixture(vec![pane_is("running"), pane_is("absent"), pane_is("running")]);
    let stream = stream(&mut fixture, 0);
    exit(shown_as(&mut fixture, "leader"), 1);
    let second = fixture.attach();
    let nonce = lead_of(&second.command).nonce;
    send(&second.peer, &role_title(&nonce, "leader", 1));
    while fixture.lead().0 != Some(PaneRole::Leader) {}
    send(&stream.peer, &frame(3, Body::Respawn(counts(1))));
    fixture.quiet();

    exit(second, 1);
    let third = fixture.attach();
    assert_eq!(reads(&fixture), 3, "it attached before its origin ran the next program");
    assert_eq!(reclaim_of(&third.command), Some(nonce));
}

#[test]
fn a_late_word_of_a_followed_restart_attaches_no_program_that_ended_since() {
    for told_before_the_exit in [true, false] {
        let mut fixture = fixture(vec![pane_is("running"), pane_is("absent")]);
        let stream = stream(&mut fixture, 0);
        exit(shown_as(&mut fixture, "leader"), 1);
        let second = fixture.attach();
        if told_before_the_exit {
            send(&stream.peer, &frame(3, Body::Respawn(counts(1))));
        }
        fixture.quiet();

        exit(second, 7);
        let again = PresentationSnapshot {
            respawns: Some(counts(1)),
            ..PresentationSnapshot::default()
        };
        fixture.quiet();
        send(&stream.peer, &frame(4, Body::Snapshot(again.clone())));
        assert!(!fixture.attaches_soon(), "it attached while its origin was asked");
        let exited = PaneEnd::Exited {
            code: Some(7),
            signal: None,
        };
        assert_eq!(pane_end(&fixture), exited);

        send(&stream.peer, &frame(5, Body::Snapshot(again)));
        assert!(!fixture.attaches_soon(), "it attached to a program that ended");
        assert_eq!(told(&fixture), [], "the exit stays the last word");
    }
}

#[test]
fn a_pane_shown_exited_and_then_restarted_attaches_once_its_busy_origin_answers() {
    let absent = (0..READS).map(|_| pane_is("absent"));
    let mut fixture = fixture(absent.chain([refusal(), pane_is("running")]).collect());
    let stream = stream(&mut fixture, 0);
    fixture.show();
    exit(fixture.attach(), 1);
    assert_eq!(pane_end(&fixture), EXITED_1);
    send(&stream.peer, &frame(3, Body::Respawn(counts(1))));
    let _again = fixture.attach();
    assert_eq!(told(&fixture), [], "the exit stays on the screen until the attach");
}

#[test]
fn a_restart_announced_by_an_origin_with_no_live_list_attaches_the_pane_again() {
    let mut fixture = fixture(vec![Script::failing(64, "unknown subcommand")]);
    let stream = stream(&mut fixture, 0);
    let first = shown_as(&mut fixture, "leader");
    send(&stream.peer, &frame(3, Body::Respawn(counts(1))));
    fixture.quiet();
    exit(first, 1);
    let _again = fixture.attach();
    assert!(told(&fixture).is_empty(), "the app heard of an end");
}

#[test]
fn a_restarted_pane_that_did_not_lead_takes_no_lead() {
    let mut fixture = fixture(vec![pane_is("running")]);
    let first = shown_as(&mut fixture, "follower");
    exit(first, 1);
    let again = fixture.attach();
    assert_eq!(reclaim_of(&again.command), None);
    assert!(!lead_of(&again.command).claim);
}

#[test]
fn a_pane_that_lost_its_lead_after_a_restart_takes_back_no_lead_later() {
    let exited = ChannelEnd::Exit {
        code: Some(1),
        signal: None,
    };
    for end in [exited, ChannelEnd::Lost("the channel was reset".to_owned())] {
        let mut fixture = fixture(vec![pane_is("running")]);
        let first = shown_as(&mut fixture, "leader");
        let led = lead_of(&first.command).nonce;
        exit(first, 1);
        let second = fixture.attach();
        assert_eq!(reclaim_of(&second.command), Some(led));
        let nonce = lead_of(&second.command).nonce;
        send(&second.peer, &role_title(&nonce, "follower", 1));
        while fixture.lead().0 != Some(PaneRole::Follower) {}

        block_on(second.peer.end(end));
        let third = fixture.attach();
        assert_eq!(reclaim_of(&third.command), None, "it took back a lead that it lost");
        assert!(!lead_of(&third.command).claim);
    }
}

#[test]
fn a_pane_whose_attach_failed_while_its_session_moved_servers_attaches_again() {
    let mut fixture = fixture(vec![pane_is("running")]);
    fixture.show();
    let first = fixture.attach();
    send(&first.peer, format!("{SESSION_GONE}\r\n").as_bytes());
    exit(first, 1);
    let _again = fixture.attach();
    assert!(told(&fixture).is_empty(), "the app heard of an end");
}

#[test]
fn a_program_that_ended_shows_its_exit_after_the_last_read() {
    let mut fixture = fixture(vec![pane_is("absent")]);
    fixture.show();
    let first = fixture.attach();
    exit(first, 7);

    let started = Instant::now();
    while started.elapsed() < PAUSE * (READS - 3) {
        assert!(told(&fixture).is_empty(), "ended before the origin could restart it");
    }
    let end = pane_end(&fixture);
    let exited = PaneEnd::Exited {
        code: Some(7),
        signal: None,
    };
    assert_eq!(end, exited);
    assert_eq!(reads(&fixture), READS as usize);
    assert!(!fixture.attaches_soon(), "an ended program is not attached");
}

#[test]
fn a_session_its_origin_no_longer_has_shows_the_ended_panel_at_once() {
    let other = daemon_name(Uuid::from_u128(0xC1));
    let mut fixture = Fixture::connected_with(vec![listing(true), listing(false)]);
    let elsewhere = inventory(true, &[(&other, "running", "00000000-0000-0000-0000-0000000000A2")]);
    fixture.transport.script(&LIVE_LIST, elsewhere);
    fixture.show();
    let first = fixture.attach();
    exit(first, 0);
    let end = pane_end(&fixture);
    assert_eq!(end, PaneEnd::Gone);
    assert_eq!(panel(&fixture), Some(PaneNotice::Ended));
    assert_eq!(reads(&fixture), 1);
}

#[test]
fn a_pane_whose_origin_gives_no_answer_shows_reconnecting_until_a_retry_finds_it_running() {
    let mut fixture = fixture(vec![refusal(), pane_is("unreadable"), pane_is("running")]);
    fixture.show();
    let first = fixture.attach();
    exit(first, 1);

    let reason = "cannot connect to ngterm".to_owned();
    assert_eq!(panel(&fixture), Some(PaneNotice::Reconnecting { reason }));
    assert!(!fixture.attaches_soon());
    let retry = |fixture: &Fixture| {
        fixture
            .core
            .retry_pane(MACHINE.to_owned(), SESSION.to_owned(), PANE.to_owned())
            .unwrap();
    };
    let asked = Instant::now();
    retry(&fixture);
    let reason = "the live session does not answer".to_owned();
    assert_eq!(
        panel(&fixture),
        Some(PaneNotice::Reconnecting { reason }),
        "an origin that cannot tell ends nothing"
    );
    assert!(asked.elapsed() < UNANSWERED_PAUSE / 2, "{:?}", asked.elapsed());
    retry(&fixture);
    assert!(fixture.attaches_soon(), "a retry asks at once");
    let after = told(&fixture);
    let cleared = MobileEvent::PaneNotice {
        pane: reference(),
        notice: None,
    };
    assert_eq!(after, [cleared], "the panel goes and no end shows");
}

#[test]
fn a_pane_whose_origin_gave_no_answer_is_asked_about_at_once_when_its_stream_or_its_machine_is_back() {
    for machine_lost in [false, true] {
        let mut fixture = fixture(vec![refusal(), pane_is("running")]);
        fixture.show();
        let first = fixture.attach();
        exit(first, 1);
        assert!(matches!(panel(&fixture), Some(PaneNotice::Reconnecting { .. })));
        let unanswered = Instant::now();
        let _stream = if machine_lost {
            fixture.transport.drop_connections(MACHINE);
            None
        } else {
            Some(stream(&mut fixture, 0))
        };
        let _again = fixture.attach();
        assert!(
            unanswered.elapsed() < UNANSWERED_PAUSE * 5 / 6,
            "{:?}",
            unanswered.elapsed()
        );
    }
}

#[test]
fn a_session_missing_from_an_incomplete_inventory_is_not_gone() {
    let mut fixture = fixture(vec![inventory(false, &[]), pane_is("running")]);
    fixture.show();
    let first = fixture.attach();
    exit(first, 1);
    let _again = fixture.attach();
    assert!(told(&fixture).is_empty(), "the app heard of an end");
}

#[test]
fn a_pane_restarted_again_soon_waits_before_it_attaches_and_shows_no_panel() {
    let mut fixture = fixture(vec![pane_is("running")]);
    fixture.show();
    let first = fixture.attach();
    exit(first, 1);
    let second = fixture.attach();
    let before = Instant::now();
    exit(second, 1);
    assert!(!fixture.attaches_soon(), "it attached with no pause");
    let third = fixture.attach();
    assert!(before.elapsed() >= Duration::from_millis(900), "{:?}", before.elapsed());
    let before = Instant::now();
    exit(third, 1);
    let _again = fixture.attach();
    assert!(
        before.elapsed() >= Duration::from_millis(1900),
        "{:?}",
        before.elapsed()
    );
    assert!(told(&fixture).is_empty(), "its origin answers, so nothing is lost");
}

#[test]
fn a_pane_waiting_after_a_restart_shows_reconnecting_once_its_machine_is_lost() {
    let mut fixture = fixture(vec![pane_is("running")]);
    fixture.show();
    let first = fixture.attach();
    exit(first, 1);
    let second = fixture.attach();
    exit(second, 1);
    assert!(!fixture.attaches_soon());
    fixture.transport.drop_connections(MACHINE);
    let reason = CONNECTION_DOWN.to_owned();
    assert_eq!(panel(&fixture), Some(PaneNotice::Reconnecting { reason }));
    let _again = fixture.attach();
    assert_eq!(panel(&fixture), None, "the panel goes with the next attach");
}

/// What `found` gives, waited for while the paused clock stands still: the panes' threads run in real time.
async fn until<T>(mut found: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + WAIT;
    loop {
        settle().await;
        if let Some(found) = found() {
            return found;
        }
        assert!(Instant::now() < deadline, "nothing came");
        std::thread::sleep(Duration::from_millis(1));
    }
}

async fn attached_now(actor: &Actor) -> Opened {
    until(|| {
        let opened = actor.transport.take_opened();
        opened.into_iter().find(|opened| opened.pty.is_some())
    })
    .await
}

/// Ends the attach `opened` on an origin that runs the pane, and returns once the pane waits to attach again.
async fn exit_into_a_wait(actor: &Actor, opened: Opened) {
    let reads = || {
        let execs = actor.transport.execs();
        execs.iter().filter(|exec| exec.command == *LIVE_LIST).count()
    };
    let before = reads();
    exit(opened, 1);
    until(|| (reads() > before).then_some(())).await;
    settle().await;
    assert!(actor.transport.take_opened().is_empty(), "it attached with no pause");
}

#[test]
fn a_wait_cut_short_by_a_retry_starts_the_waits_over_and_counts_from_the_attach() {
    local(async {
        let actor = Actor::start();
        actor.transport.script(&tree_tail(OriginShell::Posix), listing(true));
        actor.transport.script(&LIVE_LIST, pane_is("running"));
        actor.connect().await;
        actor.list().await;
        let (reply, shown) = oneshot::channel();
        actor.post(Command::ShowPane {
            machine_id: MACHINE.to_owned(),
            session_id: SESSION.to_owned(),
            pane_id: PANE.to_owned(),
            size: SIZE,
            reply,
        });
        assert!(shown.await.unwrap().is_ok());
        let retry = || actor.post(Command::RetryPane(reference()));

        exit(attached_now(&actor).await, 1);
        exit_into_a_wait(&actor, attached_now(&actor).await).await;
        tokio::time::sleep(Duration::from_secs(1)).await;
        exit_into_a_wait(&actor, attached_now(&actor).await).await;
        retry();
        exit_into_a_wait(&actor, attached_now(&actor).await).await;
        tokio::time::sleep(Duration::from_secs(1)).await;
        exit_into_a_wait(&actor, attached_now(&actor).await).await;
        retry();
        let settled = attached_now(&actor).await;
        tokio::time::sleep(SETTLE).await;
        exit(settled, 1);
        let _at_once = attached_now(&actor).await;
    });
}

#[test]
fn a_restart_announced_while_the_origin_is_asked_attaches_the_pane_at_once() {
    let mut fixture = fixture(vec![refusal(), pane_is("running")]);
    let stream = stream(&mut fixture, 0);
    fixture.show();
    let first = fixture.attach();
    exit(first, 1);
    assert!(matches!(panel(&fixture), Some(PaneNotice::Reconnecting { .. })));
    send(&stream.peer, &frame(3, Body::Respawn(counts(1))));
    assert!(fixture.attaches_soon(), "it waited for its next read");
    let _again = fixture.attach();
    let cleared = MobileEvent::PaneNotice {
        pane: reference(),
        notice: None,
    };
    assert_eq!(told(&fixture), [cleared], "the panel goes and no end shows");
    let asked = reads(&fixture);
    std::thread::sleep(PAUSE + Duration::from_millis(300));
    assert_eq!(reads(&fixture), asked, "an attached pane is asked about no more");
}

/// Shows the pane, and ends its attach on an origin that has no `live list` yet, which leaves the exit as it is.
fn shown_exited(fixture: &mut Fixture) {
    fixture.show();
    let first = fixture.attach();
    exit(first, 1);
    assert_eq!(pane_end(fixture), EXITED_1);
    assert!(!fixture.attaches_soon());
}

#[test]
fn a_pane_shown_exited_attaches_when_its_sessions_stream_is_back_and_its_origin_runs_it() {
    let mut fixture = fixture(vec![Script::failing(64, "unknown subcommand"), pane_is("running")]);
    shown_exited(&mut fixture);
    let _stream = stream(&mut fixture, 0);
    let _again = fixture.attach();
}

#[test]
fn a_pane_shown_exited_stays_so_while_its_origin_does_not_list_it_running() {
    for answer in [refusal(), pane_is("unreadable"), pane_is("absent")] {
        let mut fixture = fixture(vec![Script::failing(64, "unknown subcommand"), answer]);
        shown_exited(&mut fixture);
        let stream = stream(&mut fixture, 0);
        std::thread::sleep(PAUSE + Duration::from_millis(300));
        assert_eq!(told(&fixture), [], "the exit stays the last word");
        assert_eq!(reads(&fixture), 2, "the stream's return reads once");

        send(&stream.peer, &frame(3, Body::Ended));
        fixture.next(|event| matches!(event, MobileEvent::SessionEnded { .. }).then_some(()));
        let gone = MobileEvent::PaneEnded {
            pane: reference(),
            end: PaneEnd::Gone,
        };
        assert_eq!(told(&fixture), [gone], "the session closes with no panel");
    }
}

#[test]
fn a_pane_shown_exited_is_gone_when_its_origin_no_longer_has_the_session() {
    // the machine's `live tree` still has it, which decides nothing
    let mut fixture = fixture(vec![Script::failing(64, "unknown subcommand"), inventory(true, &[])]);
    shown_exited(&mut fixture);
    let _stream = stream(&mut fixture, 0);
    assert_eq!(pane_end(&fixture), PaneEnd::Gone);
    assert_eq!(panel(&fixture), Some(PaneNotice::Ended));
}

#[test]
fn a_stopped_pane_whose_origin_still_has_the_session_is_not_gone_and_attaches_once_it_runs() {
    // `live tree` leaves out a session whose panes do not run
    let mut fixture = Fixture::connected_with(vec![listing(true), listing(false)]);
    let mut answers: Vec<Script> = (0..READS).map(|_| pane_is("absent")).collect();
    answers.push(pane_is("running"));
    fixture.transport.script_sequence(&LIVE_LIST, answers);
    fixture.show();
    let first = fixture.attach();
    send(&first.peer, format!("{SESSION_GONE}\r\n").as_bytes());
    exit(first, 1);
    assert_eq!(pane_end(&fixture), EXITED_1);
    assert_eq!(panel(&fixture), Some(PaneNotice::Ended));

    let _stream = stream(&mut fixture, 0);
    let _again = fixture.attach();
    assert_eq!(panel(&fixture), None, "the ended panel goes");
}

#[test]
fn a_pane_hidden_while_its_origin_is_asked_is_asked_about_no_more() {
    let mut fixture = fixture(vec![pane_is("absent")]);
    fixture.show();
    let first = fixture.attach();
    exit(first, 1);
    fixture.quiet();
    fixture
        .core
        .hide_pane(MACHINE.to_owned(), SESSION.to_owned(), PANE.to_owned())
        .unwrap();
    fixture.quiet();
    let asked = reads(&fixture);
    std::thread::sleep(PAUSE + Duration::from_millis(300));
    assert_eq!(reads(&fixture), asked);
    assert!(told(&fixture).is_empty());
}
