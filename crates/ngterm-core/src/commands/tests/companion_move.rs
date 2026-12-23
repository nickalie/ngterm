//! `session.companion.move` and the sidebar's Move Under on the fakes (upstream's #1014
//! `ControlDispatcherCompanionsTests`, `ControlServerCompanionsTests`, `AppActionsCompanionsTests` and
//! `ControlServerAttachedForwardTests` companion move cases): a companion moves under another top-level session of its
//! window, and a row attached from another machine moves on its origin first, then here.

use ngterm_proto::command::SessionCmd;
use ngterm_proto::{Args, Command, Request, Response};
use serde_json::json;
use uuid::Uuid;

use super::attached_forward::{attached_beside, carries, printed};
use super::attached_forward_rows::{gui_row, hud_message, row, settle};
use super::{Fixture, args, failure, wire};
use crate::dispatch::Dispatched;
use crate::hud::HudSpec;
use crate::model::{CompanionOptions, NewSession};
use crate::remote::tree::RemoteCommandResult;
use crate::sidebar_actions::SidebarAction;

const MOVE_REFUSED: &str = "a companion moves only among its siblings; use --parent to move it under another session, or \
                            --top-level to make it a top-level session";
const OTHER_HOST: &str = "a companion moves only under a session from the same host";

fn move_under(fixture: &mut Fixture, target: Uuid, edit: impl FnOnce(&mut Args)) -> Response {
    fixture.session(SessionCmd::CompanionMove, Some(&wire(target)), args(edit))
}

fn parent_of(fixture: &Fixture, id: Uuid) -> Option<Uuid> {
    fixture.store().session(id).and_then(crate::model::Session::parent_id)
}

fn companion(fixture: &mut Fixture, parent: Uuid) -> Uuid {
    fixture
        .store_mut()
        .unwrap()
        .add_companion(parent, CompanionOptions::default(), "/home/u")
        .unwrap()
}

/// Upstream's `companionMoveRoutesParentIndexAndWindow` and
/// `testMoveCompanionPutsItUnderAFoldedParentAndAnswersWithBoth`.
#[test]
fn a_companion_moves_under_the_parent_at_the_index_and_answers_id_and_parent() {
    let mut fixture = Fixture::new(1);
    let (first, second) = (fixture.sessions[0], fixture.sessions[1]);
    let moving = companion(&mut fixture, first);
    let kept = companion(&mut fixture, second);
    let window = wire(fixture.window);

    let response = move_under(&mut fixture, moving, |a| {
        a.parent = Some(format!("  {}  ", wire(second)));
        a.index = Some(0);
        a.window = Some(window);
    });

    assert!(response.ok, "{response:?}");
    let result = response.result.unwrap();
    assert_eq!(
        (result["id"].clone(), result["parent"].clone()),
        (json!(wire(moving)), json!(wire(second)))
    );
    assert_eq!(fixture.order(fixture.workspace), [first, second, moving, kept]);
    assert_eq!(parent_of(&fixture, moving), Some(second));
}

/// Upstream's `companionMoveRefusesBadArgumentsBeforeActing`, `companionMoveRefusesPlacementAndTargetLists` and
/// `testMoveCompanionRefusesWithTheStoreReasonAndAnUnknownParent`: each refusal leaves the tree as it was.
#[test]
fn a_companion_move_refuses_its_arguments_and_targets_with_nothing_changed() {
    let mut fixture = Fixture::new(1);
    let (first, second) = (fixture.sessions[0], fixture.sessions[1]);
    let moving = companion(&mut fixture, first);
    let other = companion(&mut fixture, second);
    let parent = Some(wire(second));
    let before = fixture.order(fixture.workspace);
    let cases: Vec<(Uuid, Args, &str)> = vec![
        (moving, Args::default(), "session.companion.move needs a parent"),
        (
            moving,
            args(|a| a.parent = Some("  ".into())),
            "session.companion.move needs a parent",
        ),
        (
            moving,
            args(|a| {
                a.parent.clone_from(&parent);
                a.to = Some("up".into());
            }),
            "session.companion.move takes no workspace, --to, --after or --before",
        ),
        (
            moving,
            args(|a| {
                a.parent.clone_from(&parent);
                a.workspace = Some(wire(fixture.workspace));
            }),
            "session.companion.move takes no workspace, --to, --after or --before",
        ),
        (
            moving,
            args(|a| {
                a.parent.clone_from(&parent);
                a.targets = Some(vec![wire(moving)]);
            }),
            "session.companion.move moves one session, named by target",
        ),
        (
            moving,
            args(|a| {
                a.parent.clone_from(&parent);
                a.index = Some(-1);
            }),
            "index must be 0 or more",
        ),
        (
            second,
            args(|a| a.parent.clone_from(&parent)),
            "a session cannot move under itself",
        ),
        (
            moving,
            args(|a| a.parent = Some(wire(other))),
            "the new parent must be a top-level session",
        ),
    ];
    for (target, request, error) in cases {
        let response = fixture.session(SessionCmd::CompanionMove, Some(&wire(target)), request);
        assert_eq!(response, failure(error));
    }
    assert_eq!(fixture.order(fixture.workspace), before);
    assert_eq!(parent_of(&fixture, moving), Some(first));
}

/// Upstream's `aTopLevelSessionMovesUnderAnotherWithItsWholeGroup`: a top-level session goes under another with its
/// companions.
#[test]
fn a_top_level_session_moves_under_another_with_its_whole_group() {
    let mut fixture = Fixture::new(1);
    let (first, second) = (fixture.sessions[0], fixture.sessions[1]);
    let own = companion(&mut fixture, first);
    let response = move_under(&mut fixture, first, |a| a.parent = Some(wire(second)));
    assert!(response.ok, "{response:?}");
    assert_eq!(response.result.unwrap()["parent"], json!(wire(second)));
    assert_eq!(fixture.order(fixture.workspace), [second, first, own]);
    assert_eq!(parent_of(&fixture, first), Some(second));
    assert_eq!(parent_of(&fixture, own), Some(second));
}

/// The parent resolves in the companion's own window: a parent in another window is no session of this one.
#[test]
fn the_parent_resolves_in_the_companions_own_window() {
    let mut fixture = Fixture::new(0);
    let first = fixture.sessions[0];
    let moving = companion(&mut fixture, first);
    let other = fixture.core.library_mut().new_window(Some("other"));
    let elsewhere = fixture
        .core
        .library()
        .store(other)
        .and_then(crate::model::AppStore::active_session)
        .map(crate::model::Session::id)
        .unwrap();

    let response = move_under(&mut fixture, moving, |a| a.parent = Some(wire(elsewhere)));

    assert_eq!(response, failure(&format!("no such session: {}", wire(elsewhere))));
    assert_eq!(parent_of(&fixture, moving), Some(first));
}

/// The sibling-only refusal of `session.move` names the move that changes a parent.
#[test]
fn a_workspace_move_of_a_companion_names_parent() {
    let mut fixture = Fixture::new(0);
    let first = fixture.sessions[0];
    let moving = companion(&mut fixture, first);
    let other = fixture.store_mut().unwrap().add_workspace("other");
    let response = fixture.session(
        SessionCmd::Move,
        Some(&wire(moving)),
        args(|a| a.workspace = Some(wire(other))),
    );
    assert_eq!(response, failure(MOVE_REFUSED));
}

/// Upstream's `testMoveCompanionPutsItUnderAnotherSessionAtTheSlot` and
/// `testARefusedMoveShowsTheReasonInATimedHudOverTheSession`: Move Under and a drop into another group move the
/// companion; a refusal shows in a timed HUD over it.
#[test]
fn the_sidebars_move_moves_the_companion_and_shows_a_refusal_over_it() {
    let mut fixture = Fixture::new(1);
    let bodies = tempfile::tempdir().unwrap();
    fixture.core.set_hud_body_dir(bodies.path().to_path_buf());
    let (first, second) = (fixture.sessions[0], fixture.sessions[1]);
    let moving = companion(&mut fixture, first);
    let window = fixture.window;

    let action = |parent, index| SidebarAction::MoveCompanion {
        session: moving,
        parent,
        index,
    };
    assert!(fixture.core.sidebar_action(window, action(second, Some(0))));
    assert_eq!(parent_of(&fixture, moving), Some(second));
    assert_eq!(fixture.order(fixture.workspace), [first, second, moving]);

    let workspace = fixture.workspace;
    let remote = fixture
        .store_mut()
        .unwrap()
        .add_session(
            workspace,
            NewSession {
                remote_host: Some("far".into()),
                select: false,
                ..NewSession::at_cwd("/r")
            },
        )
        .unwrap();
    assert!(fixture.core.sidebar_action(window, action(remote, None)));
    assert_eq!(parent_of(&fixture, moving), Some(second));
    let hud = fixture
        .store()
        .session(moving)
        .and_then(|session| session.overlay.effective_hud_spec());
    let expected = HudSpec {
        hide_after: Some(5.0),
        ..HudSpec::new(format!("Move Companion: {OTHER_HOST}"))
    };
    assert_eq!(hud, Some(expected));
}

// MARK: - a row attached from another machine

const PARENT_SESSION: &str = "0A0B0C0D-0000-0000-0000-0000000000B0";
const COMPANION_SESSION: &str = "0A0B0C0D-0000-0000-0000-0000000000C0";

fn ok_reply() -> RemoteCommandResult {
    printed(&json!({"ok": true, "result": {"id": COMPANION_SESSION, "parent": PARENT_SESSION}}))
}

/// The viewer's row `a`, a second row `b` and a companion `c` of `a`, all from the same origin, every later ssh call
/// answered from `replies`.
struct Rows {
    viewer: super::viewer::Viewer,
    script: std::sync::Arc<super::attached_forward::Script>,
    a: Uuid,
    b: Uuid,
    c: Uuid,
}

fn rows(replies: Vec<RemoteCommandResult>) -> Rows {
    let (mut viewer, script) = row(replies);
    let a = viewer.session;
    let b = attached_beside(&mut viewer, "origin", PARENT_SESSION, None);
    let c = attached_beside(&mut viewer, "origin", COMPANION_SESSION, Some(a));
    Rows {
        viewer,
        script,
        a,
        b,
        c,
    }
}

fn move_attached(rows: &mut Rows, parent: Uuid, index: Option<i64>) -> Response {
    let target = wire(rows.c);
    rows.viewer.fixture.send(
        Command::Session(SessionCmd::CompanionMove),
        Some(&target),
        args(|a| {
            a.parent = Some(wire(parent));
            a.index = index;
        }),
    )
}

/// Upstream's `testACompanionMoveRunsOnTheOriginByItsIDsThenTakesTheSlotHere`: the origin appends it under its own
/// parent, this machine puts the row at the asked slot.
#[test]
fn an_attached_companion_moves_on_its_origin_then_here_at_the_asked_slot() {
    let mut rows = rows(vec![ok_reply()]);
    let sibling = attached_beside(
        &mut rows.viewer,
        "origin",
        "0A0B0C0D-0000-0000-0000-0000000000D0",
        Some(rows.b),
    );
    let b = rows.b;

    let response = move_attached(&mut rows, b, Some(0));

    assert!(response.ok, "{response:?}");
    let result = response.result.unwrap();
    assert_eq!(
        (result["id"].clone(), result["parent"].clone()),
        (json!(wire(rows.c)), json!(wire(b)))
    );
    let lines = rows.script.lines();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(
        carries(
            &lines[0],
            &[
                "session",
                "move",
                "--target",
                COMPANION_SESSION,
                "--parent",
                PARENT_SESSION
            ]
        ),
        "{lines:?}"
    );
    assert!(!lines[0].contains("--index"), "the origin appends: {lines:?}");
    let store = rows.viewer.fixture.store();
    let group: Vec<Uuid> = store.companions(b).into_iter().map(crate::model::Session::id).collect();
    assert_eq!(group, [rows.c, sibling]);
}

/// Upstream's `testACompanionMoveTheChecksHereRefuseNeverReachesTheOrigin`: a reorder under its own parent stays here.
#[test]
fn a_move_under_the_rows_own_parent_reorders_here_without_asking_the_origin() {
    let mut rows = rows(Vec::new());
    let a = rows.a;
    let later = attached_beside(
        &mut rows.viewer,
        "origin",
        "0A0B0C0D-0000-0000-0000-0000000000E0",
        Some(a),
    );
    let response = move_attached(&mut rows, a, None);
    assert!(response.ok, "{response:?}");
    assert!(rows.script.lines().is_empty());
    let group: Vec<Uuid> = rows
        .viewer
        .fixture
        .store()
        .companions(a)
        .into_iter()
        .map(crate::model::Session::id)
        .collect();
    assert_eq!(group, [later, rows.c]);
}

/// Upstream's `testACompanionMoveTheChecksHereRefuseNeverReachesTheOrigin`: a local parent, a companion parent and an
/// unknown one are refused here.
#[test]
fn an_attached_companion_move_refused_here_never_asks_the_origin() {
    let mut rows = rows(Vec::new());
    let workspace = rows.viewer.fixture.workspace;
    let local = rows
        .viewer
        .fixture
        .store_mut()
        .unwrap()
        .add_session(workspace, NewSession::at_cwd("/l"))
        .unwrap();
    let a = rows.a;
    let sibling = attached_beside(
        &mut rows.viewer,
        "origin",
        "0A0B0C0D-0000-0000-0000-0000000000F0",
        Some(a),
    );
    assert_eq!(move_attached(&mut rows, local, None), failure(OTHER_HOST));
    assert_eq!(
        move_attached(&mut rows, sibling, None),
        failure("the new parent must be a top-level session")
    );
    let unknown = move_attached(&mut rows, Uuid::new_v4(), None);
    assert!(!unknown.ok, "{unknown:?}");
    assert!(rows.script.lines().is_empty());
    assert_eq!(
        rows.viewer.fixture.store().session(rows.c).unwrap().parent_id(),
        Some(a)
    );
}

#[test]
fn an_attached_companion_move_the_origin_refuses_changes_nothing_here() {
    let refused = printed(&json!({"ok": false, "error": "not a companion"}));
    let mut rows = rows(vec![refused]);
    let b = rows.b;
    assert_eq!(move_attached(&mut rows, b, None), failure("not a companion"));
    assert_eq!(
        rows.viewer.fixture.store().session(rows.c).unwrap().parent_id(),
        Some(rows.a)
    );
}

/// An origin whose CLI predates `--parent` refuses the line before sending anything.
#[test]
fn an_origin_too_old_for_the_move_is_named() {
    let usage = RemoteCommandResult {
        status: 64,
        stdout: String::new(),
        stderr: "Error: Unknown option '--parent'".to_owned(),
    };
    let mut rows = rows(vec![usage]);
    let b = rows.b;
    assert_eq!(
        move_attached(&mut rows, b, None),
        failure("the ngterm on origin is too old for this")
    );
    assert_eq!(
        rows.viewer.fixture.store().session(rows.c).unwrap().parent_id(),
        Some(rows.a)
    );
}

/// Upstream's `testAnOriginMoveWhoseRowLeftThisMacMeanwhileSaysItMovedOnlyThere`: the parent closed here while the
/// origin moved it.
#[test]
fn a_move_the_origin_made_that_cannot_land_here_says_it_moved_there_only() {
    let mut rows = rows(vec![ok_reply()]);
    let request = Request {
        target: Some(wire(rows.c)),
        args: Some(args(|a| a.parent = Some(wire(rows.b)))),
        ..Request::new(Command::Session(SessionCmd::CompanionMove))
    };
    let mut dispatched = rows.viewer.fixture.core.begin(&request);
    let b = rows.b;
    rows.viewer
        .fixture
        .store_mut()
        .unwrap()
        .close_exactly(&std::collections::HashSet::from([b]));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let response = loop {
        assert!(std::time::Instant::now() < deadline, "the move never finished");
        dispatched = match dispatched {
            Dispatched::Pending { resume, .. } => {
                std::thread::sleep(std::time::Duration::from_millis(5));
                resume(&mut rows.viewer.fixture.core)
            }
            Dispatched::Done(response) => break response,
        };
    };
    assert_eq!(response, failure("moved on origin, but not here: no such session"));
    assert_eq!(
        rows.viewer.fixture.store().session(rows.c).unwrap().parent_id(),
        Some(rows.a)
    );
}

/// Upstream's `testAGuiMoveOfAnAttachedCompanionAsksTheOrigin`: the sidebar's move asks the origin with a
/// panel over the row.
#[test]
fn the_sidebars_move_of_an_attached_companion_asks_its_origin() {
    let (mut viewer, script, _bodies) = gui_row(vec![ok_reply()]);
    let a = viewer.session;
    let b = attached_beside(&mut viewer, "origin", PARENT_SESSION, None);
    let c = attached_beside(&mut viewer, "origin", COMPANION_SESSION, Some(a));
    let window = viewer.fixture.window;
    assert!(viewer.fixture.core.sidebar_action(
        window,
        SidebarAction::MoveCompanion {
            session: c,
            parent: b,
            index: None,
        }
    ));
    settle(&mut viewer);
    assert_eq!(viewer.fixture.store().session(c).unwrap().parent_id(), Some(b));
    assert!(carries(
        &script.lines()[0],
        &[
            "session",
            "move",
            "--target",
            COMPANION_SESSION,
            "--parent",
            PARENT_SESSION
        ]
    ));
    assert_eq!(hud_message(&viewer), None);
}

// MARK: - several rows dropped on a top-level row (upstream's #1227)

fn group_of(fixture: &Fixture, parent: Uuid) -> Vec<Uuid> {
    fixture
        .store()
        .companions(parent)
        .into_iter()
        .map(crate::model::Session::id)
        .collect()
}

/// Upstream's `movingSeveralSessionsUnderAParentKeepsTheirOrderAndGroupsAheadOfItsCompanions`.
#[test]
fn several_sessions_nest_in_order_with_their_groups_ahead_of_the_parents_companions() {
    let mut fixture = Fixture::new(1);
    let (target, first) = (fixture.sessions[0], fixture.sessions[1]);
    let workspace = fixture.workspace;
    let second = fixture
        .store_mut()
        .unwrap()
        .add_session(workspace, NewSession::at_cwd("/second"))
        .unwrap();
    let resident = companion(&mut fixture, target);
    let (a, b) = (companion(&mut fixture, first), companion(&mut fixture, first));
    let c = companion(&mut fixture, second);
    let window = fixture.window;

    let nest = SidebarAction::NestSessions {
        sessions: vec![first, second],
        parent: target,
    };
    assert!(fixture.core.sidebar_action(window, nest));

    assert_eq!(group_of(&fixture, target), [first, a, b, second, c, resident]);
    assert_eq!(fixture.order(workspace), [target, first, a, b, second, c, resident]);
}

/// One row of the drop that cannot nest keeps the whole drop where it was, the reason over its first row.
#[test]
fn a_nest_with_one_refused_row_moves_none() {
    let mut fixture = Fixture::new(1);
    let bodies = tempfile::tempdir().unwrap();
    fixture.core.set_hud_body_dir(bodies.path().to_path_buf());
    let (target, first) = (fixture.sessions[0], fixture.sessions[1]);
    let (window, workspace) = (fixture.window, fixture.workspace);
    let remote = NewSession {
        remote_host: Some("far".into()),
        select: false,
        ..NewSession::at_cwd("/r")
    };
    let remote = fixture.store_mut().unwrap().add_session(workspace, remote).unwrap();

    let nest = SidebarAction::NestSessions {
        sessions: vec![first, remote],
        parent: target,
    };
    assert!(fixture.core.sidebar_action(window, nest));

    assert!(group_of(&fixture, target).is_empty());
    let hud = fixture
        .store()
        .session(first)
        .and_then(|session| session.overlay.effective_hud_spec())
        .expect("the reason over the first row");
    assert_eq!(hud.message, format!("Move Companion: {OTHER_HOST}"));
    let empty = SidebarAction::NestSessions {
        sessions: Vec::new(),
        parent: target,
    };
    assert!(!fixture.core.sidebar_action(window, empty));
}

const SECOND_COMPANION: &str = "0A0B0C0D-0000-0000-0000-0000000000D0";

/// Three attached companions of `a`, `c`, `d` and one already under `b`, nested under `b` with the origin's `replies`.
fn nest_attached(replies: Vec<RemoteCommandResult>) -> (super::viewer::Viewer, Vec<String>, [Uuid; 4]) {
    let (mut viewer, script, _bodies) = gui_row(replies);
    let a = viewer.session;
    let b = attached_beside(&mut viewer, "origin", PARENT_SESSION, None);
    let c = attached_beside(&mut viewer, "origin", COMPANION_SESSION, Some(a));
    let d = attached_beside(&mut viewer, "origin", SECOND_COMPANION, Some(a));
    let resident = attached_beside(&mut viewer, "origin", "0A0B0C0D-0000-0000-0000-0000000000E0", Some(b));
    let own = attached_beside(&mut viewer, "origin", "0A0B0C0D-0000-0000-0000-0000000000F0", Some(b));
    let window = viewer.fixture.window;
    let nest = SidebarAction::NestSessions {
        sessions: vec![c, own, d],
        parent: b,
    };
    assert!(viewer.fixture.core.sidebar_action(window, nest));
    assert!(script.lines().len() <= 1, "the second row waits for the first reply");
    settle(&mut viewer);
    (viewer, script.lines(), [c, own, d, resident])
}

/// Each attached row asks its origin in turn, and one that only reorders here keeps its turn among them.
#[test]
fn several_attached_rows_nest_one_after_another_in_order() {
    let (viewer, lines, [c, own, d, resident]) = nest_attached(vec![ok_reply(), ok_reply()]);
    assert_eq!(lines.len(), 2, "{lines:?}");
    for (line, session) in lines.iter().zip([COMPANION_SESSION, SECOND_COMPANION]) {
        let words = ["session", "move", "--target", session, "--parent", PARENT_SESSION];
        assert!(carries(line, &words), "{lines:?}");
    }
    let b = viewer.fixture.store().session(c).unwrap().parent_id().unwrap();
    assert_eq!(group_of(&viewer.fixture, b), [c, own, d, resident]);
}

#[test]
fn the_first_row_an_origin_refuses_stops_the_rest_of_the_drop() {
    let refused = printed(&json!({"ok": false, "error": "no such session"}));
    let (viewer, lines, [c, own, d, resident]) = nest_attached(vec![refused, ok_reply()]);
    assert_eq!(lines.len(), 1, "{lines:?}");
    let store = viewer.fixture.store();
    let b = store.session(own).unwrap().parent_id().unwrap();
    assert_eq!(group_of(&viewer.fixture, b), [resident, own]);
    for row in [c, d] {
        assert_eq!(store.session(row).unwrap().parent_id(), Some(viewer.session));
    }
}
