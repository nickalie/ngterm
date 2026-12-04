//! A top-level session moved under another with its companions, and a companion made top-level again (upstream's
//! #1073 cases of `AppStoreCompanionsTests`).

use uuid::Uuid;

use super::companions::{Group, companion, cwd, tree_changed};
use super::support::{add, ids};
use crate::model::{AppStore, CompanionPromotion, CompanionPromotionRefusal, Session};
use crate::remote::catalog::operation::RemoteSessionPlacement;

fn companions(store: &AppStore, parent: Uuid) -> Vec<Uuid> {
    store.companions(parent).into_iter().map(Session::id).collect()
}

#[test]
fn a_top_level_session_moves_under_another_with_its_companions_as_the_same_sessions() {
    let mut g = Group::new();
    let third = companion(&mut g.store, g.after, cwd("/third"));
    g.store
        .session_mut(g.first)
        .unwrap()
        .split_surface
        .replace(Box::new(ngterm_host::fakes::FakeSurface::new("right")));
    g.store.move_companion(g.parent, g.after, None).unwrap();
    assert_eq!(g.order(), [g.after, third, g.parent, g.first, g.second]);
    for row in [g.parent, g.first, g.second] {
        assert_eq!(g.session(row).parent_id(), Some(g.after));
    }
    assert!(
        g.session(g.first).split_surface.is_present(),
        "its terminal goes with it"
    );
    assert!(companions(&g.store, g.parent).is_empty());
}

#[test]
fn a_moved_top_level_group_takes_the_requested_slot() {
    for (index, slot) in [(0, 0), (1, 1), (usize::MAX, 1)] {
        let mut g = Group::new();
        let third = companion(&mut g.store, g.after, cwd("/third"));
        g.store.move_companion(g.parent, g.after, Some(index)).unwrap();
        let mut expected = vec![third];
        expected.splice(slot..slot, [g.parent, g.first, g.second]);
        assert_eq!(companions(&g.store, g.after), expected, "index {index}");
    }
}

#[test]
fn a_top_level_group_moves_into_another_workspace_keeping_its_selected_companion() {
    let mut g = Group::new();
    let other = add(&mut g.store, g.personal, "/other");
    let tail = add(&mut g.store, g.personal, "/tail");
    g.store.select_session(Some(g.first));
    g.store.move_companion(g.parent, other, None).unwrap();
    assert_eq!(g.order(), [g.after]);
    assert_eq!(ids(&g.store, g.personal), [other, g.parent, g.first, g.second, tail]);
    assert_eq!(g.store.selected_session_id(), Some(g.first));
}

#[test]
fn a_moved_top_level_group_round_trips_through_snapshot() {
    let mut g = Group::new();
    g.store.move_companion(g.parent, g.after, None).unwrap();
    let mut restored = AppStore::new();
    restored.restore(&g.store.snapshot(), false);
    let sessions = &restored.workspaces()[0].sessions;
    assert_eq!(
        sessions.iter().map(Session::id).collect::<Vec<_>>(),
        [g.after, g.parent, g.first, g.second]
    );
    assert!(sessions[1..].iter().all(|row| row.parent_id() == Some(g.after)));
}

type PromotionCase = (&'static str, fn(&Group) -> CompanionPromotion, [usize; 4]);

/// Upstream's `CompanionPromotionCase` against `[parent, first, second, after]`, numbered from 1.
#[test]
fn a_promoted_companion_becomes_a_top_level_session_where_placed() {
    let cases: [PromotionCase; 8] = [
        ("after own group", |_| CompanionPromotion::AfterOwnGroup, [1, 3, 2, 4]),
        (
            "before parent",
            |g| CompanionPromotion::Beside(g.parent, false),
            [2, 1, 3, 4],
        ),
        (
            "after sibling",
            |g| CompanionPromotion::Beside(g.second, true),
            [1, 3, 2, 4],
        ),
        (
            "after next group",
            |g| CompanionPromotion::Beside(g.after, true),
            [1, 3, 4, 2],
        ),
        (
            "slot 0",
            |g| CompanionPromotion::Workspace(g.work, Some(0)),
            [2, 1, 3, 4],
        ),
        (
            "slot 1",
            |g| CompanionPromotion::Workspace(g.work, Some(1)),
            [1, 3, 2, 4],
        ),
        (
            "slot none",
            |g| CompanionPromotion::Workspace(g.work, None),
            [1, 3, 4, 2],
        ),
        (
            "slot 9",
            |g| CompanionPromotion::Workspace(g.work, Some(9)),
            [1, 3, 4, 2],
        ),
    ];
    for (name, placement, order) in cases {
        let mut g = Group::new();
        let rows = [g.parent, g.first, g.second, g.after];
        g.store.promote_companion(g.first, placement(&g)).unwrap();
        assert_eq!(g.order(), order.map(|at| rows[at - 1]), "{name}");
        assert_eq!(g.session(g.first).parent_id(), None, "{name}");
        assert_eq!(g.session(g.second).parent_id(), Some(g.parent), "{name}");
    }
}

#[test]
fn a_companion_promoted_into_another_workspace_leaves_its_group_there() {
    let mut g = Group::new();
    g.store.select_session(Some(g.first));
    g.store
        .promote_companion(g.first, CompanionPromotion::Workspace(g.personal, None))
        .unwrap();
    assert_eq!(ids(&g.store, g.personal), [g.first]);
    assert_eq!(g.session(g.first).parent_id(), None);
    assert_eq!(companions(&g.store, g.parent), [g.second]);
    assert_eq!(g.store.selected_session_id(), Some(g.first));
}

#[test]
fn a_promotion_refuses_what_it_cannot_place_and_agrees_with_can_promote() {
    let mut g = Group::new();
    let cases = [
        (
            g.parent,
            CompanionPromotion::AfterOwnGroup,
            CompanionPromotionRefusal::NotCompanion,
        ),
        (
            g.first,
            CompanionPromotion::Beside(g.first, true),
            CompanionPromotionRefusal::OwnAnchor,
        ),
        (
            g.first,
            CompanionPromotion::Workspace(Uuid::new_v4(), None),
            CompanionPromotionRefusal::NoSuchWorkspace,
        ),
        (
            g.first,
            CompanionPromotion::Beside(Uuid::new_v4(), false),
            CompanionPromotionRefusal::NoSuchSession,
        ),
        (
            Uuid::new_v4(),
            CompanionPromotion::AfterOwnGroup,
            CompanionPromotionRefusal::NoSuchSession,
        ),
    ];
    for (id, placement, refusal) in cases {
        assert_eq!(g.store.can_promote_companion(id, placement), Err(refusal));
        assert_eq!(g.store.promote_companion(id, placement), Err(refusal));
    }
    assert_eq!(g.order(), [g.parent, g.first, g.second, g.after]);
    assert_eq!(
        g.store
            .can_promote_companion(g.first, CompanionPromotion::AfterOwnGroup),
        Ok(())
    );
}

#[test]
fn companion_promotion_refusals_carry_their_message() {
    let messages = [
        CompanionPromotionRefusal::NoSuchSession,
        CompanionPromotionRefusal::NotCompanion,
        CompanionPromotionRefusal::NoSuchWorkspace,
        CompanionPromotionRefusal::OwnAnchor,
    ]
    .map(CompanionPromotionRefusal::message);
    assert_eq!(
        messages,
        [
            "no such session",
            "not a companion",
            "no such workspace",
            "a session cannot be placed beside itself",
        ]
    );
}

#[test]
fn a_promotion_placement_names_the_anchor_an_owner_elsewhere_places_by() {
    let g = Group::new();
    let placement = |promotion| g.store.promotion_placement(g.first, promotion);
    assert_eq!(placement(CompanionPromotion::AfterOwnGroup), None);
    assert_eq!(
        placement(CompanionPromotion::Workspace(g.work, Some(1))),
        Some(RemoteSessionPlacement::Before(g.after))
    );
    assert_eq!(
        placement(CompanionPromotion::Workspace(g.work, None)),
        Some(RemoteSessionPlacement::Workspace(g.work))
    );
    assert_eq!(
        placement(CompanionPromotion::Workspace(g.personal, Some(0))),
        Some(RemoteSessionPlacement::Workspace(g.personal))
    );
    assert_eq!(
        placement(CompanionPromotion::Beside(g.parent, false)),
        Some(RemoteSessionPlacement::Before(g.parent))
    );
    assert_eq!(
        placement(CompanionPromotion::Beside(g.after, true)),
        Some(RemoteSessionPlacement::After(g.after))
    );
}

#[test]
fn a_promotion_that_keeps_the_order_still_announces_the_tree() {
    let mut store = AppStore::new();
    let work = store.add_workspace("work");
    let parent = add(&mut store, work, "/p");
    let child = companion(&mut store, parent, cwd("/c"));
    tree_changed(&mut store);
    store
        .promote_companion(child, CompanionPromotion::AfterOwnGroup)
        .unwrap();
    assert_eq!(ids(&store, work), [parent, child]);
    assert_eq!(store.session(child).and_then(Session::parent_id), None);
    assert!(tree_changed(&mut store));
}

#[test]
fn a_promoted_companion_round_trips_through_snapshot_as_top_level() {
    let mut g = Group::new();
    g.store
        .promote_companion(g.second, CompanionPromotion::AfterOwnGroup)
        .unwrap();
    let mut restored = AppStore::new();
    restored.restore(&g.store.snapshot(), false);
    assert_eq!(restored.session(g.second).and_then(Session::parent_id), None);
    assert_eq!(companions(&restored, g.parent), [g.first]);
}

/// A session added to `work` as attached from host `box`.
fn remote(g: &mut Group, cwd: &str) -> Uuid {
    g.store
        .add_session(
            g.work,
            crate::model::NewSession {
                remote_host: Some("box".to_owned()),
                ..crate::model::NewSession::at_cwd(cwd)
            },
        )
        .unwrap()
}

/// Upstream's `onlyARowFromAnotherHostIsReportedWhenItBecomesTopLevel`.
#[test]
fn only_a_row_from_another_host_is_reported_when_it_becomes_top_level() {
    let mut g = Group::new();
    let host = remote(&mut g, "/h");
    let row = remote(&mut g, "/r");
    g.store.nest(row, host);
    g.store.take_promoted_remote_rows();

    g.store
        .promote_companion(g.first, CompanionPromotion::AfterOwnGroup)
        .unwrap();
    g.store
        .promote_companion(row, CompanionPromotion::AfterOwnGroup)
        .unwrap();
    let _ = g.store.promote_companion(row, CompanionPromotion::AfterOwnGroup);

    assert_eq!(g.store.take_promoted_remote_rows(), [row]);
    assert!(g.store.take_promoted_remote_rows().is_empty(), "a take empties it");
}

/// Upstream's `aRowFromAnotherHostLeftTopLevelByItsParentsCloseIsReported`.
#[test]
fn a_row_from_another_host_left_top_level_by_its_parents_close_is_reported() {
    let mut g = Group::new();
    let host = remote(&mut g, "/h");
    let row = remote(&mut g, "/r");
    g.store.nest(row, host);
    g.store.take_promoted_remote_rows();

    g.store.close_exactly(&[g.parent, g.first].into_iter().collect());
    g.store.close_exactly(&std::iter::once(host).collect());

    assert_eq!(g.session(row).parent_id(), None);
    assert_eq!(g.store.take_promoted_remote_rows(), [row]);
}

#[test]
fn a_row_from_another_host_left_top_level_by_its_parent_closing_alone_is_reported() {
    let mut g = Group::new();
    let host = remote(&mut g, "/h");
    let row = remote(&mut g, "/r");
    g.store.nest(row, host);
    g.store.take_promoted_remote_rows();

    g.store.close_session_alone(g.parent);
    g.store.close_session_alone(host);

    assert_eq!(g.session(row).parent_id(), None);
    assert_eq!(g.store.take_promoted_remote_rows(), [row]);
}
