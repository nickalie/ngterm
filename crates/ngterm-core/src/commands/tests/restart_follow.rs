//! A restart's follow past its reply (upstream's `ServerActionsRestartTests` and `ControlServerRestartTests`,
//! `b374388f`, #1057): a new shell that comes up after the reply's wait is still published as a respawn, within the
//! follow window, and only while the pane still holds the shell that restart started.

use std::time::{Duration, Instant};

use ngterm_host::KillOutcome;
use ngterm_host::fakes::FakeSurface;
use ngterm_proto::command::{Command, SessionCmd};
use ngterm_proto::{Request, Response};
use serde_json::json;

use super::live::{Live, UNVERIFIED, begin_restart, block_kills, drive, finish_restart_as, live};
use super::remote::{OLDER_KINDS, Viewer, subscribe_listing};
use super::{args, wire};
use crate::commands::restart_follow::RestartWaits;
use crate::live::daemon_name;
use crate::model::{CompanionOptions, PrimaryPaneExit, StatusPane};

const SHORT: Duration = Duration::from_millis(50);

/// A live pane whose restart answers unverified: the new shell is not listed within the reply's wait.
fn unverified(follow: Duration) -> (Live, Viewer) {
    let mut live = live();
    live.core().live.restart_waits = RestartWaits { shell: SHORT, follow };
    let session = live.session;
    let (_, viewer) = subscribe_listing(live.core(), session, "mirror", &OLDER_KINDS);
    let dispatched = begin_restart(&mut live);
    let response = drive(live.core(), dispatched, |core, _| {
        core.take_pane_replacements();
        std::thread::sleep(Duration::from_millis(5));
    });
    assert_eq!(response.error.as_deref(), Some(UNVERIFIED));
    (live, viewer)
}

fn holds(live: &mut Live) -> u32 {
    let pane = live.left;
    live.core().live.restart_holds.count(pane)
}

/// Runs the remote tick until no follow is left.
fn settle(live: &mut Live) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while live.core().restart_follows_waiting() {
        assert!(Instant::now() < deadline, "the follow never ended");
        assert!(
            live.core().remote_wake().is_some(),
            "a waiting follow must wake the tick"
        );
        live.core().remote_tick(Instant::now());
        std::thread::sleep(Duration::from_millis(10));
    }
    live.core().commit();
}

fn new_shell(live: &Live, leader: i32) {
    live.host
        .set_record(&daemon_name(live.left), Some(1), Some(leader), None);
}

fn restart_request(live: &Live) -> Request {
    Request {
        cmd: Command::Session(SessionCmd::Restart),
        target: Some(wire(live.session)),
        args: Some(args(|a| {
            (a.pane, a.command) = (Some("left".to_owned()), Some("true".to_owned()));
        })),
    }
}

fn respawns(viewer: &Viewer) -> Vec<serde_json::Value> {
    viewer
        .frames("pane.respawn")
        .into_iter()
        .map(|frame| frame["respawn"]["generations"].clone())
        .collect()
}

#[test]
fn a_shell_seen_after_the_reply_is_published_once_and_releases_the_pane() {
    let (mut live, viewer) = unverified(Duration::from_secs(60));
    assert_eq!(
        holds(&mut live),
        1,
        "the pane stays listed running while its shell is awaited"
    );
    assert!(respawns(&viewer).is_empty());

    new_shell(&live, 200);
    settle(&mut live);

    let daemon = daemon_name(live.left);
    assert_eq!(respawns(&viewer), [json!({daemon: 1})]);
    assert_eq!(holds(&mut live), 0);
}

#[test]
fn a_shell_never_seen_in_the_follow_window_is_never_published() {
    let (mut live, viewer) = unverified(Duration::from_millis(300));

    settle(&mut live);
    new_shell(&live, 200);
    live.core().remote_tick(Instant::now());
    live.core().commit();

    assert!(respawns(&viewer).is_empty(), "{:?}", viewer.kinds());
    assert_eq!(holds(&mut live), 0);
}

#[test]
fn a_later_restart_whose_kill_fails_leaves_the_first_follow_its_hold() {
    let (mut live, viewer) = unverified(Duration::from_secs(60));
    let daemon = daemon_name(live.left);
    new_shell(&live, 200);
    live.host
        .set_kill_outcome(&daemon, Some(KillOutcome::Failed("SessionUnresponsive".to_owned())));

    let request = restart_request(&live);
    let second = live.core().begin(&request);
    let refused: Response = drive(live.core(), second, |_, _| std::thread::sleep(Duration::from_millis(5)));

    assert!(
        refused
            .error
            .as_deref()
            .is_some_and(|error| error.ends_with("nothing was started")),
        "{refused:?}"
    );
    assert_eq!(holds(&mut live), 1, "the refused restart releases only its own hold");
    settle(&mut live);
    assert_eq!(respawns(&viewer), [json!({daemon: 1})]);
    assert_eq!(holds(&mut live), 0);
}

#[test]
fn a_later_restart_whose_kill_succeeds_ends_the_first_follow() {
    let (mut live, viewer) = unverified(Duration::from_secs(60));
    new_shell(&live, 200);

    let request = restart_request(&live);
    let second = live.core().begin(&request);
    let response = finish_restart_as(&mut live, second, 300);
    assert_eq!(response.result.unwrap()["restart"]["newPid"], 300);
    settle(&mut live);

    let daemon = daemon_name(live.left);
    assert_eq!(
        respawns(&viewer),
        [json!({daemon: 1})],
        "only the later restart's shell is published"
    );
    assert_eq!(holds(&mut live), 0);
}

#[test]
fn a_restart_whose_session_is_parked_in_undo_close_is_still_published() {
    let (mut live, viewer) = unverified(Duration::from_secs(60));
    let session = live.session;
    assert!(live.fixture.store_mut().unwrap().soft_close_session(session));

    new_shell(&live, 200);
    settle(&mut live);

    assert!(live.fixture.store().pending_close_session(session).is_some());
    let daemon = daemon_name(live.left);
    assert_eq!(respawns(&viewer), [json!({daemon: 1})]);
    assert_eq!(holds(&mut live), 0);
}

#[test]
fn a_restart_whose_pane_closes_past_undo_publishes_nothing() {
    let (mut live, viewer) = unverified(Duration::from_secs(60));
    let session = live.session;
    assert!(live.fixture.store_mut().unwrap().close_session(session).is_some());

    new_shell(&live, 200);
    settle(&mut live);

    assert!(respawns(&viewer).is_empty(), "{:?}", viewer.kinds());
    assert_eq!(holds(&mut live), 0);
}

#[test]
fn a_parent_respawn_during_the_follow_publishes_nothing_for_the_restart() {
    let (mut live, viewer) = unverified(Duration::from_secs(60));
    let session = live.session;
    let options = CompanionOptions {
        select: false,
        ..CompanionOptions::default()
    };
    let store = live.fixture.store_mut().unwrap();
    store.add_companion(session, options, "/home/u").unwrap();
    assert_eq!(store.close_primary_pane(session), PrimaryPaneExit::Respawned);
    // the frontend mounts the respawned terminal under the pane's token, so only the respawn count tells it apart
    store
        .session_mut(session)
        .unwrap()
        .pane_slot_mut(StatusPane::Left)
        .replace(Box::new(FakeSurface::new(wire(live.left)).with_live_session(true)));

    new_shell(&live, 200);
    settle(&mut live);

    assert!(respawns(&viewer).is_empty(), "{:?}", viewer.kinds());
    assert_eq!(holds(&mut live), 0);
}

#[test]
fn a_session_parked_in_undo_during_the_reply_wait_keeps_its_follow() {
    let mut live = live();
    live.core().live.restart_waits = RestartWaits {
        shell: Duration::from_millis(200),
        follow: Duration::from_secs(60),
    };
    let session = live.session;
    let (_, viewer) = subscribe_listing(live.core(), session, "mirror", &OLDER_KINDS);
    let dispatched = begin_restart(&mut live);
    let mut parked = false;
    let response = drive(live.core(), dispatched, |core, _| {
        if !core.take_pane_replacements().is_empty() {
            let store = core.library_mut().store_for_session_mut(session).unwrap();
            parked = store.soft_close_session(session);
        }
        std::thread::sleep(Duration::from_millis(5));
    });
    assert!(parked);
    assert_eq!(response.error.as_deref(), Some(UNVERIFIED));
    assert!(
        live.core().restart_follows_waiting(),
        "the parked pane's shell is still awaited"
    );

    new_shell(&live, 200);
    settle(&mut live);

    let daemon = daemon_name(live.left);
    assert_eq!(respawns(&viewer), [json!({daemon: 1})]);
    assert_eq!(holds(&mut live), 0);
}

#[test]
fn a_shell_found_while_a_later_restart_kills_it_is_not_published() {
    let (mut live, viewer) = unverified(Duration::from_secs(60));
    let (entered, release) = block_kills(&mut live);
    new_shell(&live, 200);

    let request = restart_request(&live);
    let second = live.core().begin(&request);
    entered.recv_timeout(Duration::from_secs(5)).unwrap();
    let until = Instant::now() + Duration::from_millis(500);
    while Instant::now() < until {
        live.core().remote_tick(Instant::now());
        std::thread::sleep(Duration::from_millis(10));
    }
    live.core().commit();
    assert!(
        respawns(&viewer).is_empty(),
        "published a shell under a kill: {:?}",
        viewer.kinds()
    );

    release.send(()).unwrap();
    let response = finish_restart_as(&mut live, second, 300);
    assert_eq!(response.result.unwrap()["restart"]["newPid"], 300);
    settle(&mut live);

    let daemon = daemon_name(live.left);
    assert_eq!(respawns(&viewer), [json!({daemon: 1})]);
    assert_eq!(holds(&mut live), 0);
}
