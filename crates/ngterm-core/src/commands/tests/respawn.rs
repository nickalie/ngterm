//! A parent's respawn carried to its viewers (upstream's `ControlServerRespawnTests.swift`): the origin publishes
//! `pane.respawn` once a different live leader runs under the daemon's name, and a viewer's held pane attaches again
//! only for a respawn it has not attached to yet.

use std::time::{Duration, Instant};

use serde_json::json;
use uuid::Uuid;

use ngterm_proto::Command;
use ngterm_proto::command::SessionCmd;

use super::attached_forward::{
    ORIGIN_SESSION, answer_of, answered_after, attached, attaches, hide_split, printed, restart_right, restarted,
};
use super::live::{live, spawn_live};
use super::remote::{OLDER_KINDS, subscribe_listing};
use super::viewer::{Viewer, headless_viewer_built, viewer_built};
use super::wire;
use crate::live::daemon_name;
use crate::model::{CompanionOptions, StatusPane};
use crate::pane_env::uuid_string;
use crate::remote::attached_route::RESTART_RESPAWN_KIND;
use ngterm_host::fakes::FakeSurface;

fn viewer() -> Viewer {
    viewer_built(false, |_| {})
}

fn respawns(generations: &serde_json::Value) -> serde_json::Value {
    json!({"epoch": "e1", "generations": generations})
}

impl Viewer {
    fn primary(&self) -> Uuid {
        self.session().pane_identity
    }

    /// The primary replica's attach exited cleanly; its terminal holds.
    fn held(&mut self) {
        let token = wire(self.primary());
        self.fixture.core.pane_held(self.session, &token);
        self.fixture.core.commit();
    }

    fn respawn(&mut self, generation: i64) {
        let daemon = daemon_name(self.origin.0);
        self.frame(json!({"kind": "pane.respawn", "respawn": respawns(&json!({daemon: generation}))}));
    }

    fn reattaches(&mut self) -> usize {
        self.fixture
            .core
            .take_pane_replacements()
            .iter()
            .filter(|replacement| replacement.remote && replacement.session == self.session)
            .count()
    }
}

#[test]
fn the_origin_publishes_a_respawn_once_a_different_live_leader_runs_under_the_name() {
    let mut live = live();
    let parent = live.session;
    let options = CompanionOptions {
        select: false,
        ..CompanionOptions::default()
    };
    live.fixture
        .store_mut()
        .unwrap()
        .add_companion(parent, options, "/home/u")
        .unwrap();
    spawn_live(&mut live);
    let daemon = daemon_name(live.left);
    live.host.set_record(&daemon, Some(1), Some(20), None);
    live.fixture
        .core
        .live
        .leaders
        .borrow_mut()
        .accept(Some([(daemon.clone(), 20)].into()));
    let (_, viewer) = subscribe_listing(&mut live.fixture.core, parent, "mirror", &OLDER_KINDS);
    let snapshot = viewer.last("snapshot").unwrap();
    let epoch = snapshot["snapshot"]["respawns"]["epoch"].clone();
    assert_eq!(snapshot["snapshot"]["respawns"]["generations"], json!({}));

    assert!(live.fixture.core.pane_exited(parent, &wire(live.left)));
    live.fixture.core.commit();
    assert_eq!(live.fixture.store().session(parent).unwrap().primary_respawns(), 1);
    // the old leader still listed is not the new shell
    live.fixture.core.remote_tick(Instant::now());
    live.host.set_record(&daemon, Some(1), Some(21), None);
    let deadline = Instant::now() + Duration::from_secs(5);
    while viewer.frames("pane.respawn").is_empty() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
        live.fixture.core.remote_tick(Instant::now());
    }

    let frames = viewer.frames("pane.respawn");
    assert_eq!(frames.len(), 1, "{:?}", viewer.kinds());
    assert_eq!(
        frames[0]["respawn"],
        json!({"epoch": epoch, "generations": {&daemon: 1}})
    );
    // a later subscriber's snapshot carries every count, once the frontend mounted the fresh terminal
    let surface = FakeSurface::new(wire(live.left)).with_live_session(true);
    live.fixture
        .store_mut()
        .and_then(|store| store.session_mut(parent))
        .unwrap()
        .pane_slot_mut(StatusPane::Left)
        .replace(Box::new(surface));
    let (_, later) = subscribe_listing(&mut live.fixture.core, parent, "mirror", &OLDER_KINDS);
    assert_eq!(
        later.last("snapshot").unwrap()["snapshot"]["respawns"],
        json!({"epoch": epoch, "generations": {daemon: 1}})
    );
}

#[test]
fn a_held_viewer_pane_reattaches_only_after_the_origin_respawned_it() {
    let mut viewer = viewer();
    viewer.connect(&json!({"respawns": respawns(&json!({}))}));
    viewer.held();
    assert_eq!(
        viewer.reattaches(),
        0,
        "a clean exit with no respawn keeps the exit prompt"
    );

    viewer.respawn(1);

    assert_eq!(viewer.reattaches(), 1);
}

/// A restart from here asks the origin to hold its program for this machine's attach, and on `ngterm-headless` the
/// origin's own terminal leads the new pane: an attach that the respawn starts before the reply claims the lead, which
/// lets the program run. On a desktop origin, which holds nothing, it claims nothing. The reply of a confirmed restart
/// then claims the lead on both. After a refused restart, the attach claims nothing.
#[test]
fn a_restart_held_for_this_machine_reattaches_claiming_the_lead() {
    let done = |viewer: &Viewer| {
        printed(&json!({"ok": true, "result": {"id": ORIGIN_SESSION,
            "restart": {"paneID": uuid_string(viewer.origin.0), "oldPid": 10, "newPid": 11}}}))
    };
    for (headless, ok, claims) in [
        (true, true, vec![true, true]),
        (false, true, vec![false, true]),
        (true, false, vec![false]),
    ] {
        let viewer = if headless {
            headless_viewer_built(false)
        } else {
            viewer()
        };
        let reply = if ok {
            done(&viewer)
        } else {
            printed(&json!({"ok": false, "error": "no such pane"}))
        };
        let (mut viewer, script) = attached(viewer, &["layout", RESTART_RESPAWN_KIND], vec![reply]);
        let request = ngterm_proto::Request {
            cmd: Command::Session(SessionCmd::Restart),
            target: Some(wire(viewer.session)),
            args: Some(super::args(|a| {
                a.pane = Some("left".to_owned());
                a.command = Some("htop".to_owned());
            })),
        };
        let respawned = |viewer: &mut Viewer| {
            viewer.held();
            viewer.respawn(1);
        };
        let response = answered_after(&mut viewer, &request, |viewer| {
            if ok {
                respawned(viewer);
            }
        });
        assert_eq!(response.ok, ok, "{response:?}");
        assert!(script.lines()[0].contains("--attach-pending"), "{:?}", script.lines());
        if !ok {
            respawned(&mut viewer);
        }
        let claimed: Vec<bool> = attaches(&mut viewer).into_iter().map(|(_, claims)| claims).collect();
        assert_eq!(claimed, claims, "{headless} {ok}");
    }
}

#[test]
fn a_restart_confirmed_before_the_respawn_leaves_no_claim_for_a_later_one() {
    for (hidden, claims) in [(false, vec![true, false]), (true, vec![false])] {
        let (mut viewer, script) = attached(
            headless_viewer_built(true),
            &["layout", RESTART_RESPAWN_KIND],
            Vec::new(),
        );
        let origin_right = viewer.origin.1;
        script
            .replies
            .lock()
            .unwrap()
            .push_back(restarted(&uuid_string(origin_right)));
        let request = restart_right(&viewer);
        let response = answered_after(&mut viewer, &request, |viewer| {
            if hidden {
                hide_split(viewer);
            }
        });
        assert!(response.ok, "{response:?}");
        assert!(script.lines()[0].contains("--attach-pending"), "{:?}", script.lines());

        let right = viewer.session().split_pane_identity.unwrap();
        viewer.fixture.core.pane_held(viewer.session, &wire(right));
        let daemon = daemon_name(origin_right);
        viewer.frame(json!({"kind": "pane.respawn", "respawn": respawns(&json!({daemon: 1}))}));

        let claimed: Vec<bool> = attaches(&mut viewer).into_iter().map(|(_, claims)| claims).collect();
        assert_eq!(claimed, claims, "hidden: {hidden}");
    }
}

/// Two restarts of one pane overlap, and the origin runs them one after the other. The reply of the first, confirmed or
/// refused, leaves the claim of the second, whose held program runs only when this machine leads.
#[test]
fn the_reply_of_one_restart_leaves_the_claim_of_an_overlapping_one() {
    for confirmed in [true, false] {
        let (mut viewer, script) = attached(
            headless_viewer_built(true),
            &["layout", RESTART_RESPAWN_KIND],
            Vec::new(),
        );
        let origin_right = viewer.origin.1;
        let right = viewer.session().split_pane_identity.unwrap();
        let done = || restarted(&uuid_string(origin_right));
        let refused = || printed(&json!({"ok": false, "error": "pane did not restart"}));
        let request = restart_right(&viewer);
        let send = |viewer: &mut Viewer, reply| {
            script.replies.lock().unwrap().push_back(reply);
            let step = viewer.fixture.core.begin(&request);
            // the ssh call of each request must take its own reply
            let deadline = Instant::now() + Duration::from_secs(5);
            while !script.replies.lock().unwrap().is_empty() {
                assert!(Instant::now() < deadline, "the origin was not asked");
                std::thread::sleep(Duration::from_millis(1));
            }
            step
        };
        let first = send(&mut viewer, if confirmed { done() } else { refused() });
        let second = send(&mut viewer, done());
        let respawn_claims = |viewer: &mut Viewer, generation: i64| {
            viewer.fixture.core.pane_held(viewer.session, &wire(right));
            let daemon = daemon_name(origin_right);
            viewer.frame(json!({"kind": "pane.respawn", "respawn": respawns(&json!({daemon: generation}))}));
            claims(viewer)
        };

        if confirmed {
            assert_eq!(respawn_claims(&mut viewer, 1), [true], "the respawn of the first");
        }
        assert_eq!(answer_of(&mut viewer, first).ok, confirmed);
        assert_eq!(claims(&mut viewer), vec![true; usize::from(confirmed)]);

        assert_eq!(respawn_claims(&mut viewer, 2), [true], "first confirmed: {confirmed}");
        assert!(answer_of(&mut viewer, second).ok);
        assert_eq!(claims(&mut viewer), [true]);

        assert_eq!(respawn_claims(&mut viewer, 3), [false], "no restart is in flight");
    }
}

/// Whether each remote attach the frontend is asked for claims the lead.
fn claims(viewer: &mut Viewer) -> Vec<bool> {
    attaches(viewer).into_iter().map(|(_, claims)| claims).collect()
}

#[test]
fn a_respawn_known_before_the_held_exit_reattaches_at_the_exit() {
    let mut viewer = viewer();
    let daemon = daemon_name(viewer.origin.0);
    viewer.connect(&json!({"respawns": respawns(&json!({&daemon: 2}))}));
    viewer.respawn(3);
    assert_eq!(viewer.reattaches(), 0, "a live pane is not reattached");

    viewer.held();

    assert_eq!(viewer.reattaches(), 1);
}

#[test]
fn a_local_wait_exit_is_not_entered_and_a_closed_rows_entry_is_pruned() {
    let mut viewer = viewer();
    let local = viewer.fixture.sessions[0];
    let local_pane = viewer.fixture.store().session(local).unwrap().pane_identity;
    viewer.fixture.core.pane_held(local, &wire(local_pane));
    assert!(
        viewer.fixture.core.remote.viewer.respawns.entry(local_pane).is_none(),
        "a local pane never enters the book"
    );

    viewer.connect(&json!({"respawns": respawns(&json!({}))}));
    let primary = viewer.primary();
    assert!(viewer.fixture.core.remote.viewer.respawns.entry(primary).is_some());
    let session = viewer.session;
    viewer.fixture.store_mut().unwrap().close_session(session);
    viewer.fixture.core.commit();
    viewer.fixture.core.remote_tick(Instant::now());
    assert!(viewer.fixture.core.remote.viewer.respawns.entry(primary).is_none());
}

#[test]
fn a_soft_closed_row_keeps_its_held_exit_through_undo_and_is_pruned_once_final() {
    let mut viewer = viewer();
    viewer.connect(&json!({"respawns": respawns(&json!({}))}));
    viewer.held();
    let (session, primary) = (viewer.session, viewer.primary());

    assert!(viewer.fixture.store_mut().unwrap().soft_close_session(session));
    viewer.fixture.core.commit();
    viewer.fixture.core.remote_tick(Instant::now());
    assert!(
        viewer
            .fixture
            .core
            .remote
            .viewer
            .respawns
            .entry(primary)
            .is_some_and(|entry| entry.held),
        "a soft-closed row keeps its state"
    );
    assert!(viewer.fixture.store_mut().unwrap().undo_pending_close(None));
    viewer.fixture.core.commit();
    // the row's stream comes back with the row, and its snapshot reports the respawn made meanwhile
    let daemon = daemon_name(viewer.origin.0);
    viewer.connect(&json!({"respawns": respawns(&json!({daemon: 1}))}));
    assert_eq!(
        viewer.reattaches(),
        1,
        "the respawn delivered after undo still reattaches the held pane"
    );

    assert!(viewer.fixture.store_mut().unwrap().soft_close_session(session));
    assert!(
        viewer
            .fixture
            .store_mut()
            .unwrap()
            .finalize_pending_close_of_session(session)
    );
    viewer.fixture.core.commit();
    assert!(
        viewer.fixture.core.remote_wake().is_some(),
        "the entry keeps the tick alive"
    );
    viewer.fixture.core.remote_tick(Instant::now());
    assert!(
        viewer.fixture.core.remote.viewer.respawns.entry(primary).is_none(),
        "the tick prunes the last row's entry once it is final"
    );
}
