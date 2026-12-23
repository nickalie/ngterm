//! Where an Open Recent reopen puts a companion, ported from upstream's `AppStoreCompanionsTests`
//! (`closingARowOfAReopenedWorkspace…`, `reopeningASessionEntry…`): under its parent wherever the parent is open in the
//! window, or top-level when the window does not hold the parent.

use std::time::SystemTime;

use ngterm_proto::events::EventKind;
use uuid::Uuid;

use super::support::{add, add_background, ids};
use crate::model::snapshot::session_snapshot;
use crate::model::{AppStore, NewSession, Session};
use crate::persist::{
    RecentClosedItem, RecentClosedKind, RecentClosedSession, RecentClosedWorkspace, SessionSnapshot, WorkspaceSnapshot,
};

/// A window whose workspace `home` holds `parent`, then `neighbor`.
struct Rows {
    store: AppStore,
    home: Uuid,
    parent: Uuid,
    neighbor: Uuid,
}

impl Rows {
    fn new() -> Self {
        let mut store = AppStore::new();
        let home = store.add_workspace("home");
        let parent = add(&mut store, home, "/parent");
        let neighbor = add(&mut store, home, "/neighbor");
        Self {
            store,
            home,
            parent,
            neighbor,
        }
    }

    fn saved(&self, id: Uuid) -> SessionSnapshot {
        session_snapshot(self.store.session(id).expect("the session exists"))
    }

    /// Reopens an entry of workspace `id` with `sessions`.
    fn reopen(&mut self, id: Uuid, sessions: Vec<SessionSnapshot>, selected: Option<Uuid>) {
        let entry = item(
            None,
            Some(RecentClosedWorkspace {
                snapshot: WorkspaceSnapshot {
                    id,
                    name: "reopened".to_owned(),
                    sessions,
                    collapsed: None,
                    tint: None,
                    root: None,
                },
                selected_session_id: selected,
                focus_member: None,
            }),
        );
        assert!(self.store.restore_recent_closed(&entry));
    }

    /// Reopens an entry of session `snapshot`, closed in `home` together with `companions`.
    fn reopen_session(&mut self, snapshot: SessionSnapshot, companions: Vec<SessionSnapshot>) {
        let entry = item(
            Some(RecentClosedSession {
                root: None,
                workspace_id: self.home,
                workspace_name: "home".to_owned(),
                workspace_index: 0,
                session_index: 1,
                snapshot,
                companions: Some(companions),
            }),
            None,
        );
        assert!(self.store.restore_recent_closed(&entry));
    }

    fn companions(&self) -> Vec<Uuid> {
        self.store
            .companions(self.parent)
            .into_iter()
            .map(Session::id)
            .collect()
    }

    fn parent_of(&self, id: Uuid) -> Option<Uuid> {
        self.store.session(id).expect("the session exists").parent_id()
    }
}

fn item(session: Option<RecentClosedSession>, workspace: Option<RecentClosedWorkspace>) -> RecentClosedItem {
    RecentClosedItem {
        window: None,
        id: Uuid::new_v4(),
        kind: if session.is_some() {
            RecentClosedKind::Session
        } else {
            RecentClosedKind::Workspace
        },
        title: "reopened".to_owned(),
        subtitle: None,
        closed_at: SystemTime::now(),
        session,
        workspace,
    }
}

fn saved(cwd: &str, parent: Option<Uuid>) -> SessionSnapshot {
    SessionSnapshot {
        parent_id: parent,
        ..SessionSnapshot::new(Uuid::new_v4(), cwd)
    }
}

/// Upstream's `closingARowOfAReopenedWorkspaceLeavesAnotherRowsCompanionOpen`.
#[test]
fn a_close_of_a_row_of_a_reopened_workspace_leaves_the_companion_of_another_row_open() {
    for (into_existing, saved_with_parent) in [(false, true), (false, false), (true, true)] {
        let mut h = Rows::new();
        let companion = saved("/companion", Some(h.parent));
        let id = companion.id;
        let mut sessions = vec![h.saved(h.neighbor)];
        if saved_with_parent {
            sessions.push(h.saved(h.parent));
        }
        sessions.push(companion);
        if !into_existing {
            h.store.close_session(h.neighbor);
        }
        let workspace = if into_existing { h.home } else { Uuid::new_v4() };
        h.reopen(workspace, sessions, None);

        h.store.close_session(h.neighbor);

        let case = format!("into_existing: {into_existing}, saved_with_parent: {saved_with_parent}");
        assert_eq!(h.companions(), [id], "{case}");
        assert_eq!(ids(&h.store, h.home), [h.parent, id], "{case}");
    }
}

/// Upstream's `reopeningASessionEntryLeavesAnotherRowsSavedCompanionWithItsParent`.
#[test]
fn a_reopened_session_entry_gives_the_saved_companion_of_another_row_to_its_parent() {
    let mut h = Rows::new();
    let row = saved("/row", None);
    let own = saved("/own", Some(row.id));
    let stray = saved("/stray", Some(h.parent));
    let (row_id, own_id, stray_id) = (row.id, own.id, stray.id);
    h.reopen_session(row, vec![stray, own]);
    assert_eq!(h.parent_of(own_id), Some(row_id));

    h.store.close_session(row_id);

    assert_eq!(h.companions(), [stray_id]);
    assert_eq!(ids(&h.store, h.home), [h.parent, stray_id, h.neighbor]);
}

#[test]
fn a_reopened_companion_without_a_parent_in_the_window_becomes_top_level() {
    let gone = Some(Uuid::new_v4());
    for into_existing in [false, true] {
        let mut h = Rows::new();
        let orphan = saved("/orphan", gone);
        let id = orphan.id;
        let workspace = if into_existing { h.home } else { Uuid::new_v4() };
        h.reopen(workspace, vec![saved("/row", None), orphan], None);
        assert_eq!(h.parent_of(id), None);
        assert_eq!(ids(&h.store, workspace).last(), Some(&id));
    }
    let mut h = Rows::new();
    let (row, orphan) = (saved("/row", None), saved("/orphan", gone));
    let (row_id, id) = (row.id, orphan.id);
    h.reopen_session(row, vec![orphan]);
    assert_eq!(h.parent_of(id), None);
    h.store.close_session(row_id);
    assert!(h.store.session(id).is_some());
}

#[test]
fn a_reopened_companion_of_a_converted_parent_joins_the_fresh_parent() {
    let mut h = Rows::new();
    let fresh = h.store.convert_to_companion(h.parent).unwrap();
    let companion = saved("/companion", Some(h.parent));
    let id = companion.id;

    h.reopen(Uuid::new_v4(), vec![saved("/row", None), companion], None);

    assert_eq!(h.parent_of(id), Some(fresh));
    assert_eq!(ids(&h.store, h.home), [fresh, h.parent, id, h.neighbor]);
}

#[test]
fn a_reopened_workspace_without_a_saved_selection_selects_its_own_first_session() {
    let mut h = Rows::new();
    let (companion, row) = (saved("/companion", Some(h.parent)), saved("/row", None));
    let row_id = row.id;

    h.reopen(Uuid::new_v4(), vec![companion, row], None);

    assert_eq!(h.store.selected_session_id(), Some(row_id));
}

#[test]
fn a_saved_selection_follows_a_companion_that_joined_its_parent_in_another_workspace() {
    for into_existing in [false, true] {
        let mut h = Rows::new();
        let other = h.store.add_workspace("other");
        add_background(&mut h.store, other, "/other");
        let companion = saved("/companion", Some(h.parent));
        let id = companion.id;
        let workspace = if into_existing { other } else { Uuid::new_v4() };

        h.reopen(workspace, vec![saved("/row", None), companion], Some(id));

        assert_eq!(h.companions(), [id]);
        assert_eq!(
            h.store.selected_session_id(),
            Some(id),
            "into_existing: {into_existing}"
        );
    }
}

#[test]
fn a_reopened_companion_is_announced_once_in_the_workspace_and_group_it_joined() {
    let mut h = Rows::new();
    let companion = saved("/companion", Some(h.parent));
    let id = companion.id;
    h.store.take_outbox();

    h.reopen(Uuid::new_v4(), vec![saved("/row", None), companion], None);

    let created: Vec<_> = h
        .store
        .take_outbox()
        .events
        .into_iter()
        .filter(|event| event.kind == EventKind::SessionCreated && event.session == Some(id))
        .map(|event| (event.workspace, event.payload.parent))
        .collect();
    let parent = crate::pane_env::uuid_string(h.parent);
    assert_eq!(created, [(Some(h.home), Some(parent))]);
}

#[test]
fn a_reopen_into_a_workspace_keeps_its_attached_rows_in_order() {
    let mut h = Rows::new();
    let mut attach = || {
        let spec = NewSession {
            remote_host: Some("studio".to_owned()),
            ..NewSession::at_cwd("/r")
        };
        h.store.add_session(h.home, spec).unwrap()
    };
    let rows = [attach(), attach()];
    let companion = saved("/companion", Some(h.parent));
    let id = companion.id;

    h.reopen(h.home, vec![companion], None);

    assert_eq!(ids(&h.store, h.home), [h.parent, id, h.neighbor, rows[0], rows[1]]);
}
