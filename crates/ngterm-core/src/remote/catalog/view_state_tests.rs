//! A remote window's view state (upstream's `RemoteWindowViewState` cases).

use uuid::Uuid;

use super::{RemoteWindowViewState, SessionView};
use crate::model::{AppStore, NewSession};

fn split_store() -> (AppStore, Uuid) {
    let mut store = AppStore::new();
    let workspace = store.add_workspace("w");
    let id = store.add_session(workspace, NewSession::at_cwd("/tmp")).unwrap();
    store.set_split_visibility(id, true, None);
    (store, id)
}

#[test]
fn a_rows_focus_font_and_divider_come_back_on_the_row() {
    let (mut store, id) = split_store();
    let session = store.session_mut(id).unwrap();
    session.split.focused = true;
    session.split.ratio = Some(0.3);
    session.font_size = Some(16.0);
    let view = SessionView::of(session);
    assert_eq!(view.focused_pane, session.split_pane_identity);
    session.split.focused = false;
    session.split.ratio = None;
    session.font_size = None;
    view.apply(session);
    assert!(session.split.focused);
    assert_eq!(session.split.ratio, Some(0.3));
    assert_eq!(session.font_size, Some(16.0));
}

#[test]
fn a_focused_pane_the_row_no_longer_has_is_ignored() {
    let (mut store, id) = split_store();
    let session = store.session_mut(id).unwrap();
    session.split.focused = true;
    let view = SessionView {
        focused_pane: Some(Uuid::new_v4()),
        ..SessionView::default()
    };
    view.apply(session);
    assert!(!session.split.focused);
}

#[test]
fn the_capture_leaves_out_default_rows_and_round_trips_through_its_file() {
    let (mut store, id) = split_store();
    let workspace = store.workspaces()[0].id();
    let plain = store.add_session(workspace, NewSession::at_cwd("/tmp")).unwrap();
    store.set_font_size(id, 15.0);
    store.set_workspace_expanded(workspace, false);
    let state = RemoteWindowViewState::capture(&store);
    assert_eq!(state.selected_session_id, Some(plain));
    assert_eq!(state.collapsed_workspaces, vec![workspace]);
    assert!(state.sessions.contains_key(&id));
    assert!(!state.sessions.contains_key(&plain));
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("remote").join("w.view.json");
    state.save(&path).unwrap();
    assert_eq!(RemoteWindowViewState::load(&path), state);
    assert_eq!(
        RemoteWindowViewState::load(&dir.path().join("missing")),
        RemoteWindowViewState::default()
    );
}

#[test]
fn the_file_names_every_id_in_upper_case() {
    let (mut store, id) = split_store();
    let workspace = store.workspaces()[0].id();
    store.session_mut(id).unwrap().split.focused = true;
    store.set_font_size(id, 15.0);
    store.set_workspace_expanded(workspace, false);
    let state = RemoteWindowViewState::capture(&store);
    let focused = state.sessions[&id].focused_pane.unwrap();
    let text = serde_json::to_string(&state).unwrap();
    for uuid in [id, workspace, focused] {
        let upper = uuid.to_string().to_uppercase();
        assert!(text.contains(&upper), "{uuid} in {text}");
        assert!(!text.contains(&uuid.to_string()), "{uuid} in {text}");
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("w.view.json");
    state.save(&path).unwrap();
    assert_eq!(RemoteWindowViewState::load(&path), state);
}

#[test]
fn the_sessions_are_one_array_of_alternating_ids_and_views_as_upstream_writes_them() {
    let id = Uuid::new_v4();
    let view = SessionView {
        font_size: Some(15.0),
        ..SessionView::default()
    };
    let state = RemoteWindowViewState {
        sessions: [(id, view.clone())].into(),
        ..RemoteWindowViewState::default()
    };
    let upper = id.to_string().to_uppercase();
    let written = serde_json::to_value(&state).unwrap();
    assert_eq!(written["sessions"], serde_json::json!([upper, {"fontSize": 15.0}]));
    let upstream = serde_json::json!({"sessions": [upper, {"fontSize": 15.0}]});
    assert_eq!(
        serde_json::from_value::<RemoteWindowViewState>(upstream).unwrap(),
        state
    );
    let keyed = serde_json::json!({"sessions": {upper.clone(): {"fontSize": 15.0}}});
    assert_eq!(serde_json::from_value::<RemoteWindowViewState>(keyed).unwrap(), state);
    let odd = serde_json::json!({"sessions": [upper]});
    assert!(serde_json::from_value::<RemoteWindowViewState>(odd).is_err());
}

#[test]
fn an_older_view_state_file_decodes_with_nothing_detached() {
    let state: RemoteWindowViewState = serde_json::from_str(r#"{"collapsedWorkspaces":[],"sessions":[]}"#).unwrap();
    assert!(state.detached_sessions.is_empty());
    assert!(state.detached_workspaces.is_empty());
}

#[test]
fn the_capture_keeps_what_a_detach_hides_in_upper_case() {
    let mut store = AppStore::new();
    let shown = store.add_workspace("w");
    let (hidden_row, hidden_workspace) = (Uuid::new_v4(), Uuid::new_v4());
    store.catalog_detached_sessions.insert(hidden_row);
    store.catalog_detached_workspaces.insert(hidden_workspace);
    store.catalog_hidden_views.insert(
        hidden_row,
        SessionView {
            font_size: Some(19.0),
            ..SessionView::default()
        },
    );
    store.catalog_hidden_collapsed.insert(hidden_workspace, true);
    store.catalog_hidden_collapsed.insert(shown, false);

    let state = RemoteWindowViewState::capture(&store);

    assert_eq!(state.detached_sessions, vec![hidden_row]);
    assert_eq!(state.detached_workspaces, vec![hidden_workspace]);
    assert_eq!(state.collapsed_workspaces, vec![hidden_workspace]);
    assert_eq!(
        state.sessions.get(&hidden_row).and_then(|view| view.font_size),
        Some(19.0)
    );
    let json = serde_json::to_value(&state).unwrap();
    let upper = hidden_row.to_string().to_uppercase();
    assert_eq!(json["detachedSessions"], serde_json::json!([upper]));
}

fn color(hex: &str) -> crate::model::BackgroundWatermark {
    crate::model::BackgroundWatermark {
        kind: crate::model::WatermarkKind::Color,
        image_path: None,
        text: None,
        color_hex: Some(hex.to_owned()),
        opacity: None,
        fit: None,
        position: None,
        repeats: None,
    }
}

/// Upstream's `aRowsViewSurvivesReopenWithEachPaneBackground` and `aReattachedRowKeepsItsBackgroundFoldAndContext`:
/// the background, each pane's override by pane identity, the companion fold and the context come back; the scratch's
/// override and the info line are never kept.
#[test]
fn a_rows_background_overrides_fold_and_context_come_back_and_the_info_line_stays_out() {
    let (mut store, id) = split_store();
    let session = store.session_mut(id).unwrap();
    let (left, right) = (session.pane_identity, session.split_pane_identity.unwrap());
    session.background_watermark = Some(color("#112233"));
    session.pane_backgrounds = crate::model::PaneBackgrounds {
        left: Some(color("#000001")),
        right: Some(color("#000002")),
        scratch: Some(color("#000003")),
    };
    session.companion.expanded = false;
    session.context = Some("release".to_owned());
    session.info = crate::session_info::SessionInfo::make("building", false, 0.0).ok();
    let view = SessionView::of(session);
    assert_eq!(
        view.pane_backgrounds,
        [(left, color("#000001")), (right, color("#000002"))].into()
    );
    let text = serde_json::to_string(&view).unwrap();
    assert!(!text.contains("building") && !text.contains("000003"), "{text}");
    let decoded: SessionView = serde_json::from_str(&text).unwrap();
    assert_eq!(decoded, view);

    let (mut fresh, other) = split_store();
    let row = fresh.session_mut(other).unwrap();
    row.pane_identity = left;
    row.split_pane_identity = Some(right);
    row.pane_backgrounds.scratch = Some(color("#000009"));
    decoded.apply(row);
    assert_eq!(row.background_watermark, Some(color("#112233")));
    assert_eq!(
        (
            &row.pane_backgrounds.left,
            &row.pane_backgrounds.right,
            &row.pane_backgrounds.scratch
        ),
        (
            &Some(color("#000001")),
            &Some(color("#000002")),
            &Some(color("#000009"))
        )
    );
    assert!(!row.companion.expanded);
    assert_eq!(row.context.as_deref(), Some("release"));
    assert!(row.info.is_none());
}

/// Upstream's `eachPaneBackgroundFollowsItsTerminalThroughAServerChangeWhileDetached` (swap): an override goes with
/// its pane's identity, wherever the server put that pane.
#[test]
fn each_pane_background_follows_its_terminal_through_a_swap() {
    let (mut store, id) = split_store();
    let session = store.session_mut(id).unwrap();
    let (left, right) = (session.pane_identity, session.split_pane_identity.unwrap());
    session.pane_backgrounds.left = Some(color("#000001"));
    let view = SessionView::of(session);
    session.pane_identity = right;
    session.split_pane_identity = Some(left);
    session.pane_backgrounds.left = None;
    view.apply(session);
    assert_eq!(session.pane_backgrounds.left, None);
    assert_eq!(session.pane_backgrounds.right, Some(color("#000001")));
}

/// Upstream's `theWindowsFocusFilterAndFlaggedOrderComeBackOnceOnReopen`: the focus set, its filter and the flagged
/// order are the window's own, written with it and given back to its rows; a parked row keeps its slot and a detached
/// workspace keeps its membership.
#[test]
fn the_windows_focus_filter_and_flagged_order_round_trip_and_come_back() {
    let mut store = AppStore::new();
    let (shown, detached) = (store.add_workspace("a"), store.add_workspace("b"));
    let first = store.add_session(shown, NewSession::at_cwd("/a")).unwrap();
    let second = store.add_session(shown, NewSession::at_cwd("/b")).unwrap();
    store.set_flag(true, second);
    store.set_flag(true, first);
    store.set_focused_workspace(shown);
    store.catalog_hidden_focus.insert(detached);
    let parked = Uuid::new_v4();
    store.flagged_order.insert(1, parked);
    let state = RemoteWindowViewState::capture(&store);
    assert_eq!(state.focused_workspaces, vec![shown, detached]);
    assert!(state.workspace_filter);
    assert_eq!(state.flagged_order, vec![second, parked, first]);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("w.view.json");
    state.save(&path).unwrap();
    let loaded = RemoteWindowViewState::load(&path);
    assert_eq!(loaded, state);

    let mut reopened = AppStore::new();
    let workspace = reopened.add_workspace("a");
    let one = reopened.add_session(workspace, NewSession::at_cwd("/a")).unwrap();
    let two = reopened.add_session(workspace, NewSession::at_cwd("/b")).unwrap();
    reopened.set_flags(true, &[one, two]);
    reopened.catalog_detached_workspaces.insert(detached);
    let saved = RemoteWindowViewState {
        focused_workspaces: vec![workspace, detached],
        workspace_filter: true,
        flagged_order: vec![two, parked, one, Uuid::new_v4()],
        ..RemoteWindowViewState::default()
    };
    saved.apply_window(&mut reopened, &[parked].into());
    assert!(reopened.focus.enabled);
    assert_eq!(reopened.focus.ids, [workspace].into());
    assert_eq!(reopened.catalog_hidden_focus, [detached].into());
    assert_eq!(reopened.flagged_order(), [two, parked, one]);
}

#[test]
fn an_older_view_state_file_decodes_with_no_focus_filter_or_flagged_order() {
    let state: RemoteWindowViewState = serde_json::from_str(r#"{"collapsedWorkspaces":[],"sessions":[]}"#).unwrap();
    assert!(state.focused_workspaces.is_empty() && !state.workspace_filter && state.flagged_order.is_empty());
    let written = serde_json::to_value(&state).unwrap();
    assert_eq!(written["workspaceFilter"], serde_json::json!(false));
}

/// Upstream's `RemoteWindowViewState` leads case: a shown row keeps the lead its primary and its split pane hold, as
/// Swift writes a `[UUID: String]`, and a row whose only view is a lead is still saved.
#[test]
fn a_rows_view_keeps_the_leads_its_panes_hold() {
    let (store, id) = split_store();
    let session = store.session(id).unwrap();
    let (primary, split) = (session.pane_identity, session.split_pane_identity.unwrap());
    let leads = std::collections::HashMap::from([(primary, "n1".to_owned()), (Uuid::new_v4(), "other".to_owned())]);
    let state = RemoteWindowViewState::capture_with_leads(&store, &leads);
    let view = state.sessions.get(&id).expect("a view holding only a lead");
    assert_eq!(view.leads, [(primary, "n1".to_owned())].into());
    let written = serde_json::to_value(view).unwrap();
    assert_eq!(
        written["leads"],
        serde_json::json!([primary.to_string().to_uppercase(), "n1"])
    );
    let both = std::collections::HashMap::from([(primary, "n1".to_owned()), (split, "n2".to_owned())]);
    let state = RemoteWindowViewState::capture_with_leads(&store, &both);
    assert_eq!(state.sessions[&id].leads.len(), 2);
    assert!(
        RemoteWindowViewState::capture(&store)
            .sessions
            .get(&id)
            .is_none_or(|view| view.leads.is_empty())
    );
}
