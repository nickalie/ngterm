use uuid::Uuid;

use super::super::fixture::{self, pane, session, session_with, snapshot, workspace};
use super::*;

/// Upstream's `applyingTheChangesInOrderLandsOnTheNextCatalog`.
#[test]
fn applying_the_changes_in_order_lands_on_the_next_catalog() {
    for (name, old, new) in fixture::transitions() {
        let current = snapshot(old);
        let next = snapshot(new);
        let mut applied = current.clone();
        for change in current.changes(&next) {
            applied.apply(&change);
        }
        assert_eq!(applied.workspaces, next.workspaces, "{name}");
    }
}

/// Upstream's `eachKindOfChangeIsNamedForWhatChanged`.
#[test]
fn each_kind_of_change_is_named_for_what_changed() {
    let w = Uuid::new_v4();
    let a = session("a");
    let (left, right) = (pane(), pane());
    let mut split = session_with(Uuid::new_v4(), "s", vec![left.clone(), right]);
    let current = snapshot(vec![workspace(
        w,
        "w",
        vec![a, session_with(split.id(), "s", vec![left])],
    )]);
    split.fields.name = "two".to_owned();
    let added = session("new");
    let next = snapshot(vec![workspace(w, "w2", vec![split, added])]);
    let kinds: Vec<&str> = current.changes(&next).iter().map(CatalogChange::kind).collect();
    assert_eq!(
        kinds,
        [
            "session.removed",
            "workspace.changed",
            "session.added",
            "pane.added",
            "session.changed"
        ]
    );
}

fn recent_item(id: &str) -> ngterm_proto::ControlRecentItem {
    ngterm_proto::ControlRecentItem {
        id: id.to_owned(),
        kind: "session".to_owned(),
        title: "a".to_owned(),
        subtitle: None,
        closed_at: 1.0,
        workspace_id: "w".to_owned(),
        session_ids: vec!["s".to_owned()],
        host: None,
    }
}

/// Upstream's `aChangedRecentListIsOneChangeAndAServerWithoutOneSendsNone`.
#[test]
fn a_changed_recent_list_is_one_change_and_a_server_without_one_sends_none() {
    let item = recent_item("r1");
    let mut current = snapshot(vec![]);
    current.recent = Some(Vec::new());
    let next = CatalogSnapshot {
        recent: Some(vec![item.clone()]),
        ..current.clone()
    };
    let older = CatalogSnapshot {
        recent: None,
        ..current.clone()
    };
    let mut applied = current.clone();

    let changes = current.changes(&next);
    for change in &changes {
        applied.apply(change);
    }

    assert_eq!(changes, [CatalogChange::RecentChanged(vec![item.clone()])]);
    assert_eq!(applied.recent, Some(vec![item]));
    assert!(current.changes(&older).is_empty());
}

/// Upstream's `anUnchangedCatalogHasNoChanges`.
#[test]
fn an_unchanged_catalog_has_no_changes() {
    let current = snapshot(vec![workspace(Uuid::new_v4(), "w", vec![session("s")])]);
    assert!(current.changes(&current).is_empty());
}

#[test]
fn a_change_naming_something_absent_is_a_no_op() {
    let w = Uuid::new_v4();
    let a = session("a");
    let mut catalog = snapshot(vec![workspace(w, "w", vec![a.clone()])]);
    let before = catalog.clone();
    let nowhere = Uuid::new_v4();
    for change in [
        CatalogChange::WorkspaceChanged {
            id: nowhere,
            name: "x".to_owned(),
            tint: None,
            tint_on: None,
        },
        CatalogChange::SessionAdded {
            session: session("b"),
            workspace: nowhere,
            index: 0,
        },
        CatalogChange::SessionMoved {
            id: a.id(),
            workspace: nowhere,
            index: 0,
        },
        CatalogChange::SessionMoved {
            id: nowhere,
            workspace: w,
            index: 0,
        },
        CatalogChange::SessionOrder {
            ids: vec![],
            workspace: nowhere,
        },
        CatalogChange::PaneRemoved {
            identity: nowhere,
            session: nowhere,
        },
    ] {
        catalog.apply(&change);
    }
    assert_eq!(catalog, before);
}

#[test]
fn an_index_out_of_range_lands_at_the_nearest_end() {
    let w = Uuid::new_v4();
    let (a, b, c) = (session("a"), session("b"), session("c"));
    let mut catalog = snapshot(vec![workspace(w, "w", vec![a.clone()])]);
    catalog.apply(&CatalogChange::SessionAdded {
        session: b.clone(),
        workspace: w,
        index: 99,
    });
    catalog.apply(&CatalogChange::SessionAdded {
        session: c.clone(),
        workspace: w,
        index: -3,
    });
    let order: Vec<Uuid> = catalog.workspaces[0].sessions.iter().map(CatalogSession::id).collect();
    assert_eq!(order, [c.id(), a.id(), b.id()]);
    // an unlisted session keeps its place after the listed ones
    catalog.apply(&CatalogChange::SessionOrder {
        ids: vec![b.id()],
        workspace: w,
    });
    let order: Vec<Uuid> = catalog.workspaces[0].sessions.iter().map(CatalogSession::id).collect();
    assert_eq!(order, [b.id(), c.id(), a.id()]);
}

/// Upstream's `aTintOrFlagAloneIsAChangeOfItsRow`.
#[test]
fn a_tint_or_flag_alone_is_a_change_of_its_row() {
    let w = Uuid::new_v4();
    let mut session = session("s");
    session.fields.flagged = Some(false);
    let mut before = workspace(w, "w", vec![session.clone()]);
    before.tint = Some(String::new());
    let current = snapshot(vec![before]);
    session.fields.flagged = Some(true);
    let mut after = workspace(w, "w", vec![session.clone()]);
    after.tint = Some("red".to_owned());
    after.tint_on = Some(vec!["icon".to_owned()]);
    let next = snapshot(vec![after]);
    let changes = current.changes(&next);
    let mut applied = current.clone();
    for change in &changes {
        applied.apply(change);
    }
    assert_eq!(
        changes,
        [
            CatalogChange::WorkspaceChanged {
                id: w,
                name: "w".to_owned(),
                tint: Some("red".to_owned()),
                tint_on: Some(vec!["icon".to_owned()]),
            },
            CatalogChange::SessionChanged(session.fields),
        ]
    );
    assert_eq!(applied.workspaces, next.workspaces);
}
