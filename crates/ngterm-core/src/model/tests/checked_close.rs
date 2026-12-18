//! The checked close, ported from upstream's `AppStoreCompanionsTests` (the `checkedClose…` cases), with the remote
//! rows, the ids held twice and the companion away from its parent.

use std::collections::HashSet;

use uuid::Uuid;

use super::companions::Group;
use super::support::{add, ids};
use crate::html::{HtmlOverlay, HtmlPageFlags, HtmlSource};
use crate::model::{
    AppStore, CheckedClose, CheckedCloseRefusal, CompanionOptions, NewSession, PageCompanionOptions, Session,
    SessionSeed,
};

const HOME: &str = "/home/u";

fn close(store: &mut AppStore, id: Uuid, expected: &[Uuid]) -> Result<CheckedClose, CheckedCloseRefusal> {
    store.close_session_checked(id, &expected.iter().copied().collect::<HashSet<_>>())
}

fn tree(store: &AppStore) -> Vec<Vec<Uuid>> {
    store
        .workspaces()
        .iter()
        .map(|workspace| ids(store, workspace.id()))
        .collect()
}

/// A refusal leaves the tree, Open Recent, the pending closes and the events as they were.
fn assert_refused(store: &mut AppStore, id: Uuid, expected: &[Uuid], refusal: CheckedCloseRefusal) {
    let before = (
        tree(store),
        store.recent_closed_items().len(),
        store.pending_held_session_ids(),
    );
    store.take_outbox();

    assert_eq!(close(store, id, expected), Err(refusal));

    let after = (
        tree(store),
        store.recent_closed_items().len(),
        store.pending_held_session_ids(),
    );
    assert_eq!(after, before);
    assert!(store.take_outbox().events.is_empty());
}

/// Upstream's `checkedCloseIncludesCollapsedPageCompanionsAndIgnoresListOrder`.
#[test]
fn a_checked_close_takes_folded_page_companions_and_ignores_the_list_order() {
    let mut g = Group::new();
    let source = HtmlSource::File {
        path: crate::html::os_path("/tmp/p.html"),
        grant_root: None,
    };
    let overlay = HtmlOverlay::new(source, HtmlPageFlags::default());
    let page = g
        .store
        .add_page_companion(g.parent, overlay, PageCompanionOptions::default(), HOME)
        .unwrap();
    assert!(g.store.set_session_expanded(g.parent, false));

    let done = close(&mut g.store, g.parent, &[page, g.second, g.first]).unwrap();

    assert_eq!(done.closed, [g.parent, g.first, g.second, page]);
    assert_eq!(g.order(), [g.after]);
    let items = g.store.recent_closed_items();
    assert_eq!(items.len(), 1);
    assert_eq!(done.recent, Some(items[0].id));
    let lone = close(&mut g.store, g.after, &[]).unwrap();
    assert_eq!(lone.closed, [g.after]);
}

/// Upstream's `checkedCloseRejectsMissingOrReplacedCompanions`, and a companion the caller has not read.
#[test]
fn a_checked_close_refuses_a_missing_replaced_or_unread_companion() {
    for replace in [false, true] {
        let mut g = Group::new();
        g.store.close_session(g.first);
        if replace {
            g.store
                .add_companion(g.parent, CompanionOptions::default(), HOME)
                .unwrap();
        }
        let expected = [g.first, g.second];
        assert_refused(
            &mut g.store,
            g.parent,
            &expected,
            CheckedCloseRefusal::CompanionsChanged,
        );
    }
    let mut g = Group::new();
    let expected = [g.first];
    assert_refused(
        &mut g.store,
        g.parent,
        &expected,
        CheckedCloseRefusal::CompanionsChanged,
    );
}

#[test]
fn a_checked_close_refuses_an_unknown_session() {
    let mut g = Group::new();
    assert_refused(&mut g.store, Uuid::new_v4(), &[], CheckedCloseRefusal::NoSuchSession);
}

#[test]
fn a_checked_close_refuses_a_remote_session_or_companion() {
    let mut g = Group::new();
    let remote = |parent| NewSession {
        remote_host: Some("buildbox".to_owned()),
        parent,
        ..NewSession::at_cwd("/r")
    };
    let row = g.store.add_session(g.personal, remote(None)).unwrap();
    assert_refused(&mut g.store, row, &[], CheckedCloseRefusal::Remote);
    let child = g.store.add_session(g.work, remote(Some(g.parent))).unwrap();
    let expected = [g.first, g.second, child];
    assert_refused(&mut g.store, g.parent, &expected, CheckedCloseRefusal::Remote);
}

/// Upstream's `checkedCloseRefusesADuplicateCompanionUUIDInTheSelectedWindow`, and an id a pending close holds too.
#[test]
fn a_checked_close_refuses_an_id_the_window_holds_twice() {
    let copy = |id| {
        Session::new(SessionSeed {
            id: Some(id),
            initial_cwd: "/tmp".to_owned(),
            ..SessionSeed::default()
        })
    };
    let mut g = Group::new();
    let twin = copy(g.first);
    g.workspace_sessions(g.work).insert(0, twin);
    let expected = [g.first, g.second];
    assert_refused(&mut g.store, g.parent, &expected, CheckedCloseRefusal::Ambiguous);

    let mut g = Group::new();
    assert!(g.store.soft_close_session(g.after));
    let twin = copy(g.after);
    g.workspace_sessions(g.work).push(twin);
    assert_refused(&mut g.store, g.after, &[], CheckedCloseRefusal::Ambiguous);
}

/// Upstream's `checkedCloseLeavesAnUndoableCompanionOfAConvertedParentParked`.
#[test]
fn a_checked_close_leaves_an_undoable_companion_of_a_converted_parent_parked() {
    let mut g = Group::new();
    assert!(g.store.soft_close_session(g.first));
    let fresh = g.store.convert_to_companion(g.parent).unwrap();
    let expected = [g.parent, g.second];
    assert_refused(&mut g.store, fresh, &expected, CheckedCloseRefusal::ParkedCompanions);
    assert!(g.store.undo_pending_close(None));
    assert!(g.store.session(g.first).is_some());
}

/// A partly reopened workspace can leave a companion after an unrelated row: it is named, counted and closed with its
/// parent, and the unrelated row stays.
#[test]
fn a_checked_close_takes_a_companion_that_is_away_from_its_parent() {
    let mut g = Group::new();
    let other = add(&mut g.store, g.personal, "/other");
    let position = g.order().iter().position(|id| *id == g.second).unwrap();
    let stray = g.workspace_sessions(g.work).remove(position);
    g.workspace_sessions(g.personal).push(stray);
    let near = [g.first];
    assert_refused(&mut g.store, g.parent, &near, CheckedCloseRefusal::CompanionsChanged);

    let done = close(&mut g.store, g.parent, &[g.first, g.second]).unwrap();

    assert_eq!(done.closed, [g.parent, g.first, g.second]);
    assert_eq!(g.order(), [g.after]);
    assert_eq!(ids(&g.store, g.personal), [other]);
    let items = g.store.recent_closed_items();
    let companions = items[0].session.as_ref().unwrap().companions.as_ref().unwrap();
    assert_eq!(
        companions.iter().map(|saved| saved.id).collect::<Vec<_>>(),
        [g.first, g.second]
    );
}

impl Group {
    /// The rows of `workspace` themselves, for a state no command makes.
    fn workspace_sessions(&mut self, workspace: Uuid) -> &mut Vec<Session> {
        let found = self.store.workspaces.iter_mut().find(|found| found.id() == workspace);
        &mut found.expect("the workspace exists").sessions
    }
}
