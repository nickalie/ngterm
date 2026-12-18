//! `session.close.checked` (upstream's `dispatchCheckedClose` with `ControlServerTests`' `testCheckedClose…` cases): what it
//! checks before it acts, the reply, and the refusals that change nothing.

use ngterm_proto::command::{EventsCmd, SessionCmd};
use ngterm_proto::{Args, Command, Response};
use serde_json::json;
use uuid::Uuid;

use super::{EditArgs, Fixture, answered_affected, answered_id, args, failure, wire};
use crate::model::NewSession;

const CHANGED: &str = "session companions changed; read tree before retrying";
const REMOTE: &str = "session.close.checked requires a local session and local companions";

fn companion(fixture: &mut Fixture, parent: Uuid) -> Uuid {
    let response = fixture.session(
        SessionCmd::CompanionNew,
        Some(&wire(parent)),
        args(|a| a.no_select = Some(true)),
    );
    answered_id(&response).expect("a companion")
}

fn close_in(fixture: &mut Fixture, window: Uuid, session: Uuid, expected: &[Uuid]) -> Response {
    let args = args(|a| {
        a.window = Some(wire(window));
        a.expect_companions = Some(expected.iter().map(|id| wire(*id)).collect());
    });
    fixture.session(SessionCmd::CloseChecked, Some(&wire(session)), args)
}

fn close(fixture: &mut Fixture, session: Uuid, expected: &[Uuid]) -> Response {
    close_in(fixture, fixture.window, session, expected)
}

fn observed(fixture: &mut Fixture) -> [Response; 2] {
    [Command::Tree, Command::Events(EventsCmd::Read)].map(|cmd| fixture.send(cmd, None, Args::default()))
}

/// Upstream's `testCheckedCloseRefusesACompanionAddedAfterTreeWasRead`.
#[test]
fn a_companion_added_after_the_tree_was_read_refuses_the_close_until_it_is_named() {
    let mut fixture = Fixture::new(1);
    let parent = fixture.sessions[0];
    let child = companion(&mut fixture, parent);
    let before = observed(&mut fixture);

    assert_eq!(close(&mut fixture, parent, &[]), failure(CHANGED));
    assert_eq!(observed(&mut fixture), before);
    assert!(fixture.store().recent_closed_items().is_empty());

    let exact = close(&mut fixture, parent, &[child]);

    assert_eq!(answered_id(&exact), Some(parent));
    assert_eq!(answered_affected(&exact), Some(2));
    let recent = fixture.store().recent_closed_items()[0].id;
    let result = exact.result.as_ref().unwrap();
    assert_eq!(result["closed"], json!([wire(parent), wire(child)]));
    assert_eq!(result["recentID"], json!(wire(recent)));
    assert!(result.get("undoable").is_none() && result.get("undoID").is_none());
    assert_eq!(fixture.order(fixture.workspace), [fixture.sessions[1]]);
}

#[test]
fn a_lone_session_closes_with_the_bare_receipt() {
    let mut fixture = Fixture::new(1);
    let lone = fixture.sessions[0];
    let response = close(&mut fixture, lone, &[]);
    assert_eq!(answered_id(&response), Some(lone));
    assert_eq!(answered_affected(&response), None);
    assert_eq!(response.result.as_ref().unwrap()["closed"], json!([wire(lone)]));
}

#[test]
fn the_arguments_are_checked_in_upstreams_order_before_anything_closes() {
    let mut fixture = Fixture::new(0);
    let session = wire(fixture.sessions[0]);
    let window = wire(fixture.window);
    let with = |edit: fn(&mut Args)| {
        let mut args = args(|a| {
            a.window = Some(window.clone());
            a.expect_companions = Some(Vec::new());
        });
        edit(&mut args);
        args
    };
    let target = "requires one full target UUID";
    let batch = "does not support batch or undoable close";
    let catalog = "does not support catalog operation arguments";
    let no_window = "requires a full UUID for --window";
    let before = observed(&mut fixture);
    let cases: [(Option<&str>, EditArgs, &str); 14] = [
        (None, |_| {}, target),
        (Some("active"), |_| {}, target),
        (Some(&session[..8]), |_| {}, target),
        (
            Some(&session),
            |a| a.expect_companions = None,
            "requires expectCompanions (use [] for none)",
        ),
        (Some(&session), |a| a.targets = Some(Vec::new()), batch),
        (Some(&session), |a| a.undoable = Some(true), batch),
        (Some(&session), |a| a.epoch = Some("e".into()), catalog),
        (Some(&session), |a| a.rev = Some(1), catalog),
        (Some(&session), |a| a.panes = Some(Vec::new()), catalog),
        (Some(&session), |a| a.scratch = Some("s".into()), catalog),
        (Some(&session), |a| a.window = None, no_window),
        (Some(&session), |a| a.window = Some("active".into()), no_window),
        (
            Some(&session),
            |a| a.expect_companions = Some(vec!["zzz".into()]),
            "requires full UUIDs in expectCompanions",
        ),
        (
            Some(&session),
            |a| (a.window, a.expect_companions) = (None, Some(vec!["zzz".into()])),
            no_window,
        ),
    ];
    for (target, edit, reason) in cases {
        let args = with(edit);
        assert_eq!(
            fixture.session(SessionCmd::CloseChecked, target, args.clone()),
            failure(&format!("session.close.checked {reason}")),
            "{target:?} {args:?}"
        );
    }
    assert_eq!(observed(&mut fixture), before);
    let response = fixture.session(
        SessionCmd::CloseChecked,
        Some(&session),
        with(|a| a.undoable = Some(false)),
    );
    assert!(response.ok, "undoable false asks for nothing: {response:?}");
}

#[test]
fn a_session_or_window_that_is_not_there_is_named() {
    let mut fixture = Fixture::new(0);
    let (window, session) = (fixture.window, fixture.sessions[0]);
    let unknown = Uuid::from_u128(1);
    assert_eq!(
        close_in(&mut fixture, window, unknown, &[]),
        failure(&format!("no such session: {}", wire(unknown)))
    );
    assert_eq!(
        close_in(&mut fixture, unknown, session, &[]),
        failure(&format!("no such window: {}", wire(unknown)))
    );
    let other = fixture.core.library_mut().new_window(None);
    assert_eq!(
        close_in(&mut fixture, other, session, &[]),
        failure(&format!("no such session: {}", wire(session))),
        "only the named window is looked in"
    );
    fixture.core.close_window(other);
    fixture.core.commit();
    assert_eq!(
        close_in(&mut fixture, other, session, &[]),
        failure("window not open — window.select it first")
    );
    assert!(fixture.store().session(session).is_some());
}

/// Upstream's `testCheckedCloseRefusesARemoteWindowAndClosesInTheExplicitLocalWindow`, and a row attached from another
/// machine in a local window.
#[test]
fn a_remote_window_or_row_is_refused_and_the_local_window_closes() {
    let mut fixture = Fixture::new(1);
    let (workspace, session) = (fixture.workspace, fixture.sessions[0]);
    let (remote, _) = fixture.core.library_mut().new_remote_window("box");
    assert_eq!(close_in(&mut fixture, remote, session, &[]), failure(REMOTE));
    let row = NewSession {
        remote_host: Some("box".to_owned()),
        ..NewSession::at_cwd("/r")
    };
    let row = fixture.store_mut().unwrap().add_session(workspace, row).unwrap();
    assert_eq!(close(&mut fixture, row, &[]), failure(REMOTE));
    assert!(fixture.store().session(row).is_some());

    assert!(close(&mut fixture, session, &[]).ok);
    assert!(fixture.store().session(session).is_none());
}

#[test]
fn a_companion_pending_undo_or_an_id_held_twice_refuses_the_close() {
    let mut fixture = Fixture::new(0);
    let parent = fixture.sessions[0];
    let child = companion(&mut fixture, parent);
    let store = fixture.store_mut().unwrap();
    assert!(store.soft_close_session(child));
    assert_eq!(
        close(&mut fixture, parent, &[]),
        failure("session group has companions pending undo")
    );
    let store = fixture.store_mut().unwrap();
    assert!(store.undo_pending_close(None));
    let copy = crate::model::Session::new(crate::model::SessionSeed {
        id: Some(child),
        ..Default::default()
    });
    store.workspaces[0].sessions.push(copy);
    assert_eq!(
        close(&mut fixture, parent, &[child]),
        failure("a session or companion UUID is duplicated in the selected window")
    );
}
