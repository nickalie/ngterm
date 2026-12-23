//! `session.companion.promote` and the sidebar's promotion on the fakes (upstream's #1073
//! `ControlDispatcherCompanionsTests`, `ServerActionsCompanionsTests`, `AppActionsCompanionsTests` and
//! `ControlServerAttachedForwardTests` promotion cases): a companion becomes a top-level session of its window, and a
//! row attached from another machine whose parent shares its origin is promoted there first, then here.

use ngterm_proto::command::SessionCmd;
use ngterm_proto::{Args, Command, Response};
use serde_json::json;
use uuid::Uuid;

use super::attached_forward::{attached_beside, carries, printed};
use super::attached_forward_rows::{gui_row, hud_message, row, settle};
use super::{Fixture, args, failure, wire};
use crate::hud::HudSpec;
use crate::model::{CompanionOptions, CompanionPromotion, NewSession, Session};
use crate::remote::tree::RemoteCommandResult;
use crate::sidebar_actions::SidebarAction;

const PLACEMENTS: &str = "session.companion.promote takes one of a workspace, --after or --before";
const OTHER_FORMS: &str = "session.companion.promote takes no --parent, --index or --to";

fn promote(fixture: &mut Fixture, target: Uuid, edit: impl FnOnce(&mut Args)) -> Response {
    fixture.session(SessionCmd::CompanionPromote, Some(&wire(target)), args(edit))
}

fn parent_of(fixture: &Fixture, id: Uuid) -> Option<Uuid> {
    fixture.store().session(id).and_then(Session::parent_id)
}

fn companion(fixture: &mut Fixture, parent: Uuid) -> Uuid {
    fixture
        .store_mut()
        .unwrap()
        .add_companion(parent, CompanionOptions::default(), "/home/u")
        .unwrap()
}

type PlacementCase = (
    &'static str,
    fn(&Fixture, Uuid) -> Args,
    fn(Uuid, Uuid, Uuid) -> Vec<Uuid>,
);

/// Upstream's `companionPromoteRoutesItsPlacement` and `aCompanionBecomesATopLevelSessionBesideAnAnchor`: with no
/// placement it lands right after its former group, else beside the anchor's whole group or in the workspace; the
/// answer is its id.
#[test]
fn a_companion_becomes_top_level_where_the_placement_says() {
    let cases: [PlacementCase; 4] = [
        (
            "after own group",
            |_, _| Args::default(),
            |first, second, moving| vec![first, moving, second],
        ),
        (
            "after an anchor",
            |fixture, _| args(|a| a.after = Some(wire(fixture.sessions[1]))),
            |first, second, moving| vec![first, second, moving],
        ),
        (
            "before an anchor's parent",
            |_, first| args(|a| a.before = Some(wire(first))),
            |first, second, moving| vec![moving, first, second],
        ),
        (
            "in a workspace",
            |fixture, _| args(|a| a.workspace = Some(wire(fixture.workspace))),
            |first, second, moving| vec![first, second, moving],
        ),
    ];
    for (name, placement, order) in cases {
        let mut fixture = Fixture::new(1);
        let (first, second) = (fixture.sessions[0], fixture.sessions[1]);
        let moving = companion(&mut fixture, first);
        let request = placement(&fixture, first);
        let response = fixture.session(SessionCmd::CompanionPromote, Some(&wire(moving)), request);
        assert!(response.ok, "{name}: {response:?}");
        assert_eq!(response.result.unwrap()["id"], json!(wire(moving)), "{name}");
        assert_eq!(parent_of(&fixture, moving), None, "{name}");
        assert_eq!(fixture.order(fixture.workspace), order(first, second, moving), "{name}");
    }
}

/// Upstream's `companionPromoteRefusesBadArgumentsBeforeActing` and the `notCompanion` answer of a second promotion:
/// each refusal leaves the tree as it was.
#[test]
fn a_promotion_refuses_its_arguments_and_a_top_level_target_with_nothing_changed() {
    let mut fixture = Fixture::new(1);
    let (first, second) = (fixture.sessions[0], fixture.sessions[1]);
    let moving = companion(&mut fixture, first);
    let before = fixture.order(fixture.workspace);
    let anchor = Some(wire(second));
    let cases: Vec<(Uuid, Args, &str)> = vec![
        (moving, args(|a| a.parent.clone_from(&anchor)), OTHER_FORMS),
        (moving, args(|a| a.index = Some(0)), OTHER_FORMS),
        (moving, args(|a| a.to = Some("up".into())), OTHER_FORMS),
        (
            moving,
            args(|a| a.targets = Some(vec![wire(moving)])),
            "session.companion.promote moves one session, named by target",
        ),
        (
            moving,
            args(|a| {
                a.workspace = Some(wire(fixture.workspace));
                a.after.clone_from(&anchor);
            }),
            PLACEMENTS,
        ),
        (
            moving,
            args(|a| {
                a.after.clone_from(&anchor);
                a.before.clone_from(&anchor);
            }),
            PLACEMENTS,
        ),
        (first, Args::default(), "not a companion"),
        (
            moving,
            args(|a| a.after = Some(wire(moving))),
            "a session cannot be placed beside itself",
        ),
    ];
    for (target, request, error) in cases {
        let response = fixture.session(SessionCmd::CompanionPromote, Some(&wire(target)), request);
        assert_eq!(response, failure(error));
    }
    let unknown = promote(&mut fixture, moving, |a| a.workspace = Some(wire(Uuid::new_v4())));
    assert!(!unknown.ok, "{unknown:?}");
    assert_eq!(fixture.order(fixture.workspace), before);
    assert_eq!(parent_of(&fixture, moving), Some(first));
}

/// The anchor resolves in the companion's own window, as a companion move's parent does.
#[test]
fn the_anchor_resolves_in_the_companions_own_window() {
    let mut fixture = Fixture::new(0);
    let first = fixture.sessions[0];
    let moving = companion(&mut fixture, first);
    let other = fixture.core.library_mut().new_window(Some("other"));
    let elsewhere = fixture
        .core
        .library()
        .store(other)
        .and_then(crate::model::AppStore::active_session)
        .map(Session::id)
        .unwrap();
    let response = promote(&mut fixture, moving, |a| a.after = Some(wire(elsewhere)));
    assert!(!response.ok, "{response:?}");
    assert_eq!(parent_of(&fixture, moving), Some(first));
}

/// Upstream's `testPromoteCompanionFromTheSidebar` and a refusal: the sidebar's Move to and drop promote the companion;
/// a refusal shows in a timed HUD over it.
#[test]
fn the_sidebars_promotion_makes_the_companion_top_level_and_shows_a_refusal_over_it() {
    let mut fixture = Fixture::new(1);
    let bodies = tempfile::tempdir().unwrap();
    fixture.core.set_hud_body_dir(bodies.path().to_path_buf());
    let (first, second) = (fixture.sessions[0], fixture.sessions[1]);
    let moving = companion(&mut fixture, first);
    let (window, workspace) = (fixture.window, fixture.workspace);
    let action = |session, promotion| SidebarAction::PromoteCompanion { session, promotion };

    assert!(fixture.core.sidebar_action(
        window,
        action(moving, CompanionPromotion::Workspace(workspace, Some(0)))
    ));
    assert_eq!(parent_of(&fixture, moving), None);
    assert_eq!(fixture.order(workspace), [moving, first, second]);

    assert!(
        fixture
            .core
            .sidebar_action(window, action(first, CompanionPromotion::AfterOwnGroup))
    );
    let hud = fixture
        .store()
        .session(first)
        .and_then(|session| session.overlay.effective_hud_spec());
    let expected = HudSpec {
        hide_after: Some(5.0),
        ..HudSpec::new("Make Top-Level Session: not a companion")
    };
    assert_eq!(hud, Some(expected));
}

// MARK: - a row attached from another machine

const PARENT_SESSION: &str = "0A0B0C0D-0000-0000-0000-0000000000B0";
const COMPANION_SESSION: &str = "0A0B0C0D-0000-0000-0000-0000000000C0";
const PROMOTE_WORDS: [&str; 5] = ["session", "move", "--target", COMPANION_SESSION, "--top-level"];

fn ok_reply() -> RemoteCommandResult {
    printed(&json!({"ok": true, "result": {"id": COMPANION_SESSION}}))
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

fn promote_attached(rows: &mut Rows, edit: impl FnOnce(&mut Args)) -> Response {
    let target = wire(rows.c);
    rows.viewer.fixture.send(
        Command::Session(SessionCmd::CompanionPromote),
        Some(&target),
        args(edit),
    )
}

fn parent_here(rows: &Rows, id: Uuid) -> Option<Uuid> {
    rows.viewer.fixture.store().session(id).and_then(Session::parent_id)
}

fn order_here(rows: &Rows) -> Vec<Uuid> {
    let fixture = &rows.viewer.fixture;
    fixture
        .order(fixture.workspace)
        .into_iter()
        .filter(|id| [rows.a, rows.b, rows.c].contains(id))
        .collect()
}

/// Upstream's `testAPromotionOfAnAttachedCompanionRunsOnItsOriginThenPlacesItHere`: the origin makes it top-level after
/// its group there, without the placement, and this machine places the row where it was asked.
#[test]
fn an_attached_companion_is_promoted_on_its_origin_then_placed_here() {
    let mut rows = rows(vec![ok_reply()]);
    let b = rows.b;
    let response = promote_attached(&mut rows, |a| a.after = Some(wire(b)));
    assert!(response.ok, "{response:?}");
    assert_eq!(response.result.unwrap()["id"], json!(wire(rows.c)));
    let lines = rows.script.lines();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(carries(&lines[0], &PROMOTE_WORDS), "{lines:?}");
    assert!(
        !lines[0].contains("--after"),
        "the origin places it after its group: {lines:?}"
    );
    assert_eq!(parent_here(&rows, rows.c), None);
    assert_eq!(order_here(&rows), [rows.a, rows.b, rows.c]);
}

/// Upstream's `testACompanionPromotedOnItsOriginDuringAReconnectFollowsTheFirstCompanionInTheNextSnapshot`: a confirmed
/// promotion seeds an empty baseline on a row that had none, since the origin's new group starts empty and a stream
/// reconnecting meanwhile would hand its first companion in as the baseline.
#[test]
fn a_companion_promoted_on_its_origin_starts_from_an_empty_baseline() {
    let mut rows = rows(vec![ok_reply()]);
    let state = |rows: &Rows| {
        let found = rows.viewer.fixture.store().session(rows.c).unwrap();
        let presented = found.remote_presentation().unwrap();
        (presented.companions_baselined, presented.followed_companions.len())
    };
    assert_eq!(state(&rows), (false, 0), "a nested row has no baseline");
    let response = promote_attached(&mut rows, |_| {});
    assert!(response.ok, "{response:?}");
    assert_eq!(state(&rows), (true, 0));
    let saved = rows
        .viewer
        .fixture
        .store()
        .remote_sessions_snapshot(&std::collections::HashMap::new())
        .unwrap();
    let row = saved.iter().find(|row| row.session_id == COMPANION_SESSION).unwrap();
    assert_eq!(
        row.companions_baselined,
        Some(true),
        "the baseline is saved with the row"
    );
}

/// Upstream's `testAnOriginWhereTheRowIsTopLevelAlreadyStillPlacesItHere`: an origin answering `not a companion` has
/// it top-level already, and the row is still placed here.
#[test]
fn an_origin_where_the_session_is_top_level_already_still_places_the_row_here() {
    let refused = printed(&json!({"ok": false, "error": "not a companion"}));
    let mut rows = rows(vec![refused]);
    let response = promote_attached(&mut rows, |_| {});
    assert!(response.ok, "{response:?}");
    assert_eq!(parent_here(&rows, rows.c), None);
    let found = rows.viewer.fixture.store().session(rows.c).unwrap();
    assert!(
        !found.remote_presentation().unwrap().companions_baselined,
        "an unconfirmed promotion seeds no baseline"
    );
}

/// Upstream's `testAPromotionOfARowNestedHereUnderAnotherHostsRowStaysHere`: a row nested here under a local row is a
/// companion on this machine alone, so no origin is asked.
#[test]
fn a_row_nested_here_under_a_local_row_is_promoted_here_without_asking_its_origin() {
    let mut rows = rows(Vec::new());
    let workspace = rows.viewer.fixture.workspace;
    let local = rows
        .viewer
        .fixture
        .store_mut()
        .unwrap()
        .add_session(workspace, NewSession::at_cwd("/l"))
        .unwrap();
    let c = rows.c;
    rows.viewer.fixture.store_mut().unwrap().nest(c, local);
    let response = promote_attached(&mut rows, |_| {});
    assert!(response.ok, "{response:?}");
    assert!(rows.script.lines().is_empty());
    assert_eq!(parent_here(&rows, c), None);
}

/// A promotion the checks here refuse never reaches the origin; one the origin refuses changes nothing here.
#[test]
fn an_attached_promotion_refused_here_or_there_changes_nothing() {
    let refused = printed(&json!({"ok": false, "error": "no such session"}));
    let mut rows = rows(vec![refused]);
    let c = rows.c;
    assert_eq!(
        promote_attached(&mut rows, |a| a.before = Some(wire(c))),
        failure("a session cannot be placed beside itself")
    );
    assert!(rows.script.lines().is_empty());
    assert_eq!(promote_attached(&mut rows, |_| {}), failure("no such session"));
    assert_eq!(parent_here(&rows, c), Some(rows.a));
}

/// An origin whose CLI predates `--top-level` refuses the line before sending anything.
#[test]
fn an_origin_too_old_for_the_promotion_is_named() {
    let usage = RemoteCommandResult {
        status: 64,
        stdout: String::new(),
        stderr: "Error: Unknown option '--top-level'".to_owned(),
    };
    let mut rows = rows(vec![usage]);
    assert_eq!(
        promote_attached(&mut rows, |_| {}),
        failure("the ngterm on origin is too old for this")
    );
    assert_eq!(parent_here(&rows, rows.c), Some(rows.a));
}

/// The sidebar's promotion of an attached companion asks its origin, then places the row here.
#[test]
fn the_sidebars_promotion_of_an_attached_companion_asks_its_origin() {
    let (mut viewer, script, _bodies) = gui_row(vec![ok_reply()]);
    let a = viewer.session;
    let c = attached_beside(&mut viewer, "origin", COMPANION_SESSION, Some(a));
    let (window, workspace) = (viewer.fixture.window, viewer.fixture.workspace);
    assert!(viewer.fixture.core.sidebar_action(
        window,
        SidebarAction::PromoteCompanion {
            session: c,
            promotion: CompanionPromotion::Workspace(workspace, None),
        }
    ));
    settle(&mut viewer);
    assert_eq!(viewer.fixture.store().session(c).unwrap().parent_id(), None);
    assert!(carries(&script.lines()[0], &PROMOTE_WORDS));
    assert_eq!(hud_message(&viewer), None);
}

// MARK: - several companions dropped among top-level rows (upstream's #1227)

/// Upstream's `promotingSeveralCompanionsAtASlotKeepsTheirOrder`, and an append for no slot or one past the end.
#[test]
fn several_companions_become_top_level_in_order_at_the_slot() {
    for (slot, at) in [(Some(0), 0), (Some(1), 1), (Some(9), 2), (None, 2)] {
        let mut fixture = Fixture::new(1);
        let (first, second) = (fixture.sessions[0], fixture.sessions[1]);
        let (a, b) = (companion(&mut fixture, first), companion(&mut fixture, second));
        let (window, workspace) = (fixture.window, fixture.workspace);

        let promote = SidebarAction::PromoteCompanions {
            sessions: vec![a, b],
            workspace,
            slot,
        };
        assert!(fixture.core.sidebar_action(window, promote));

        let mut expected = vec![first, second];
        expected.splice(at..at, [a, b]);
        assert_eq!(fixture.order(workspace), expected, "slot {slot:?}");
        assert_eq!((parent_of(&fixture, a), parent_of(&fixture, b)), (None, None));
    }
}

#[test]
fn a_promotion_with_a_top_level_session_among_the_rows_moves_none() {
    let mut fixture = Fixture::new(1);
    let bodies = tempfile::tempdir().unwrap();
    fixture.core.set_hud_body_dir(bodies.path().to_path_buf());
    let (first, second) = (fixture.sessions[0], fixture.sessions[1]);
    let moving = companion(&mut fixture, first);
    let (window, workspace) = (fixture.window, fixture.workspace);
    let promote = |sessions| SidebarAction::PromoteCompanions {
        sessions,
        workspace,
        slot: None,
    };

    assert!(fixture.core.sidebar_action(window, promote(vec![moving, second])));

    assert_eq!(parent_of(&fixture, moving), Some(first));
    let hud = fixture
        .store()
        .session(moving)
        .and_then(|session| session.overlay.effective_hud_spec())
        .expect("the reason over the first row");
    assert_eq!(hud.message, "Make Top-Level Session: not a companion");
    assert!(!fixture.core.sidebar_action(window, promote(Vec::new())));
}

/// A companion of a local parent is promoted here in its turn between two attached rows their origin answers for.
#[test]
fn several_attached_companions_are_promoted_one_after_another_with_a_local_one_in_its_turn() {
    const LAST_SESSION: &str = "0A0B0C0D-0000-0000-0000-0000000000D0";
    let (mut viewer, script, _bodies) = gui_row(vec![ok_reply(), ok_reply()]);
    let a = viewer.session;
    let c = attached_beside(&mut viewer, "origin", COMPANION_SESSION, Some(a));
    let d = attached_beside(&mut viewer, "origin", LAST_SESSION, Some(a));
    let (window, workspace) = (viewer.fixture.window, viewer.fixture.workspace);
    let local_parent = viewer.fixture.sessions[0];
    let local = companion(&mut viewer.fixture, local_parent);
    let slot = viewer
        .fixture
        .order(workspace)
        .into_iter()
        .filter(|id| parent_of(&viewer.fixture, *id).is_none())
        .position(|id| id == a);

    let promote = SidebarAction::PromoteCompanions {
        sessions: vec![c, local, d],
        workspace,
        slot,
    };
    assert!(viewer.fixture.core.sidebar_action(window, promote));
    assert_eq!(
        parent_of(&viewer.fixture, local),
        Some(local_parent),
        "it waits its turn"
    );
    settle(&mut viewer);

    let lines = script.lines();
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(carries(&lines[0], &PROMOTE_WORDS), "{lines:?}");
    assert!(lines[1].contains(LAST_SESSION), "{lines:?}");
    let order = viewer.fixture.order(workspace);
    let at = order.iter().position(|id| *id == c).unwrap();
    assert_eq!(order[at..at + 4], [c, local, d, a]);
}
