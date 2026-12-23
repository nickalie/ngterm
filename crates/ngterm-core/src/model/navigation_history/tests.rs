//! Ported from upstream's `NavigationHistoryTests.swift` and `AppStoreNavigationHistoryTests.swift`.

use super::*;
use crate::model::{NewSession, SidebarMode};

fn ids<const N: usize>() -> [Uuid; N] {
    std::array::from_fn(|_| Uuid::new_v4())
}

fn history(moves: &[(Uuid, Uuid)]) -> NavigationHistory {
    let mut history = NavigationHistory::default();
    for (origin, reached) in moves {
        history.record(*reached, Some(*origin));
    }
    history
}

fn target(history: &NavigationHistory, forward: bool, current: Uuid, valid: &[Uuid]) -> Option<Uuid> {
    let valid = valid.iter().copied().collect();
    history
        .target(forward, Some(current), &valid)
        .map(|place| history.entries[place])
}

#[test]
fn a_move_records_its_origin_once_and_its_destination() {
    let [a, b, c, x] = ids();
    assert_eq!(history(&[(a, b)]).entries, [a, b]);
    assert_eq!(history(&[(a, b), (b, c)]).entries, [a, b, c]);
    assert_eq!(
        history(&[(a, b), (x, c)]).entries,
        [a, b, x, c],
        "an unrecorded selection between"
    );
}

#[test]
fn no_move_or_no_origin_records_nothing() {
    let [a] = ids();
    let mut history = NavigationHistory::default();
    history.record(a, None);
    history.record(a, Some(a));
    assert_eq!(history, NavigationHistory::default());
}

#[test]
fn a_move_after_back_drops_what_was_ahead() {
    let [a, b, c, d] = ids();
    let mut history = history(&[(a, b), (b, c)]);
    history.visited = 1;
    history.record(d, Some(a));
    assert_eq!(history.entries, [a, d]);
    assert_eq!(history.visited, 2);
}

#[test]
fn the_oldest_visits_go_past_the_limit() {
    let visits: Vec<Uuid> = (0..=NAVIGATION_HISTORY_LIMIT).map(|_| Uuid::new_v4()).collect();
    let moves: Vec<(Uuid, Uuid)> = visits.windows(2).map(|pair| (pair[0], pair[1])).collect();
    let history = history(&moves);
    assert_eq!(history.entries, visits[1..]);
    assert_eq!(history.visited, NAVIGATION_HISTORY_LIMIT);
}

#[test]
fn back_and_forward_skip_the_current_and_the_unreachable() {
    let [a, b, c, x] = ids();
    let mut steps = history(&[(a, b), (b, c), (c, b)]);
    assert_eq!(target(&steps, false, b, &[a, b, c]), Some(c));
    assert_eq!(target(&steps, false, b, &[a, b]), Some(a));
    steps.visited = 1;
    assert_eq!(target(&steps, true, a, &[a, b, c]), Some(b));
    assert_eq!(target(&steps, true, b, &[a, b, c]), Some(c));
    assert_eq!(target(&steps, true, a, &[a]), None);
    // from a selection the history does not hold, Back starts at the cursor
    assert_eq!(target(&history(&[(a, b)]), false, x, &[a, b, x]), Some(b));
}

#[test]
fn a_removal_keeps_the_cursor_between_the_same_survivors() {
    let all: [Uuid; 4] = ids();
    let [a, b, c, d] = all;
    for (removed, visited) in [(0, 2), (2, 2), (3, 3)] {
        let mut history = history(&[(a, b), (b, c), (c, d)]);
        history.visited = 3;
        history.remove(&[all[removed]]);
        assert_eq!((history.entries.len(), history.visited), (3, visited), "{removed}");
    }
    let mut history = history(&[(a, b), (b, c)]);
    history.visited = 1;
    history.remove(&[a]);
    assert_eq!(target(&history, false, d, &[b, c, d]), None);
    assert_eq!(target(&history, true, d, &[b, c, d]), Some(b));
}

/// A window of four sessions, the first one selected.
fn window() -> (AppStore, [Uuid; 4], Uuid) {
    let mut store = AppStore::new();
    let workspace = store.add_workspace("work");
    let ids = std::array::from_fn(|_| store.add_session(workspace, NewSession::at_cwd("/tmp")).unwrap());
    store.select_session(Some(ids[0]));
    (store, ids, workspace)
}

/// Selects as a person at the window does.
fn visit(store: &mut AppStore, id: Uuid) {
    let origin = store.selected_session_id();
    store.select_session(Some(id));
    store.record_visit(origin, id);
}

fn back(store: &mut AppStore) -> Option<Uuid> {
    store.navigate_session(SessionNavigation::Back);
    store.selected_session_id()
}

fn forward(store: &mut AppStore) -> Option<Uuid> {
    store.navigate_session(SessionNavigation::Forward);
    store.selected_session_id()
}

#[test]
fn back_from_the_first_visit_returns_to_the_restored_selection() {
    let (mut store, ids, _) = window();
    assert!(!store.can_navigate_history(false), "a plain selection records nothing");
    visit(&mut store, ids[1]);
    assert_eq!(back(&mut store), Some(ids[0]));
    assert!(!store.can_navigate_history(false));
    assert_eq!(forward(&mut store), Some(ids[1]));
}

#[test]
fn back_goes_through_an_agents_move() {
    let (mut store, ids, _) = window();
    visit(&mut store, ids[1]);
    store.select_session(Some(ids[3]));
    visit(&mut store, ids[2]);
    assert_eq!(back(&mut store), Some(ids[3]));
    assert_eq!(back(&mut store), Some(ids[1]));
    assert_eq!(back(&mut store), Some(ids[0]));
}

#[test]
fn forward_skips_the_current_session() {
    let (mut store, ids, _) = window();
    visit(&mut store, ids[1]);
    visit(&mut store, ids[2]);
    back(&mut store);
    store.select_session(Some(ids[2]));
    assert!(!store.can_navigate_history(true));
    assert_eq!(forward(&mut store), Some(ids[2]));
}

#[test]
fn a_closed_session_leaves_the_history() {
    let (mut store, ids, _) = window();
    visit(&mut store, ids[1]);
    visit(&mut store, ids[2]);
    store.close_session(ids[1]);
    assert_eq!(back(&mut store), Some(ids[0]));

    let (mut store, ids, _) = window();
    visit(&mut store, ids[1]);
    visit(&mut store, ids[2]);
    back(&mut store);
    back(&mut store);
    store.select_session(Some(ids[3]));
    store.close_session(ids[0]);
    assert!(!store.can_navigate_history(false));
    assert_eq!(forward(&mut store), Some(ids[1]));
}

#[test]
fn every_close_prunes_the_history() {
    type Close = fn(&mut AppStore, [Uuid; 4], Uuid);
    let closes: [(&str, Close); 3] = [
        ("one", |store, ids, _| assert!(store.soft_close_session(ids[1]))),
        ("batch", |store, ids, _| {
            assert!(store.soft_close_sessions(&[ids[1], ids[2]]));
        }),
        ("workspace", |store, _, workspace| {
            assert!(store.soft_remove_workspace(workspace));
        }),
    ];
    for (name, close) in closes {
        let (mut store, ids, workspace) = window();
        let other = store.add_workspace("other");
        let kept = store.add_session(other, NewSession::at_cwd("/tmp")).unwrap();
        store.select_session(Some(ids[0]));
        visit(&mut store, ids[1]);
        visit(&mut store, ids[2]);
        visit(&mut store, kept);
        close(&mut store, ids, workspace);
        let entries = store.navigation_history.entries();
        assert!(!entries.contains(&ids[1]), "{name}");
        assert!(entries.contains(&kept), "{name}");
    }

    let (mut store, ids, workspace) = window();
    let other = store.add_workspace("other");
    let kept = store.add_session(other, NewSession::at_cwd("/tmp")).unwrap();
    store.select_session(Some(ids[0]));
    visit(&mut store, kept);
    store.remove_workspace(workspace);
    assert_eq!(store.navigation_history.entries(), [kept]);
}

#[test]
fn back_skips_hidden_sessions_and_forward_outlives_a_narrower_filter() {
    let (mut store, ids, _) = window();
    store.set_flag(true, ids[0]);
    store.set_flag(true, ids[2]);
    visit(&mut store, ids[1]);
    visit(&mut store, ids[2]);
    store.set_sidebar_mode(SidebarMode::Flagged);
    assert_eq!(back(&mut store), Some(ids[0]));
    assert_eq!(store.sidebar().mode, SidebarMode::Flagged);
    store.set_flag(false, ids[2]);
    assert!(!store.can_navigate_history(true));
    store.set_sidebar_mode(SidebarMode::Tree);
    assert_eq!(forward(&mut store), Some(ids[1]));
}

#[test]
fn a_step_pushes_the_recency() {
    let (mut store, ids, _) = window();
    visit(&mut store, ids[1]);
    back(&mut store);
    assert_eq!(store.session_recency().items().first(), Some(&ids[0]));
    forward(&mut store);
    assert_eq!(store.session_recency().items().first(), Some(&ids[1]));
}

#[test]
fn a_step_with_nowhere_to_go_names_its_direction() {
    let (mut store, ids, _) = window();
    let error = |store: &AppStore, to: &str| store.navigation_error(SessionNavigation::from_wire(to).unwrap());
    assert_eq!(error(&store, "back").as_deref(), Some("no session to go back to"));
    assert_eq!(error(&store, "forward").as_deref(), Some("no session to go forward to"));
    visit(&mut store, ids[1]);
    assert_eq!(error(&store, "back"), None);
}
