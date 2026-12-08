//! Each pane's `active` is kept until that pane ends it, ported from upstream's `AppStoreStatusTests`,
//! `AppStorePaneSwapTests`, `AppStoreCompanionsTests` and `RemotePresentationStateTests` (#1016): one pane's turn end
//! leaves the row on another pane's work, and `tree` reads back the panes still working.

use std::collections::HashMap;
use std::time::Instant;

use ngterm_host::fakes::FakeSurface;
use uuid::Uuid;

use super::support::add;
use crate::live::daemon_name;
use crate::model::{
    AgentIndicator, AgentStatus, AppStore, CompanionOptions, NewSession, PrimaryPaneExit, RemoteBinding,
    RemoteConnection, StatusPane,
};
use crate::remote::frames::{Body, PresentationPane, PresentationStatus};
use crate::remote::status_clear::{PresentationClearReason, PresentationStatusClear};

use AgentStatus::{Active, Blocked, Completed, Idle};
use StatusPane::{Left, Right, Scratch};

fn split_session() -> (AppStore, Uuid) {
    let mut store = AppStore::new();
    let workspace = store.add_workspace("work");
    let id = add(&mut store, workspace, "/repo");
    store.toggle_split(id, None);
    (store, id)
}

fn report(status: AgentStatus, pane: StatusPane) -> AgentIndicator {
    AgentIndicator {
        status,
        blink: status == Active,
        status_pane: Some(pane),
        ..AgentIndicator::default()
    }
}

fn post(store: &mut AppStore, id: Uuid, status: AgentStatus, pane: StatusPane) {
    store.apply_control_status(report(status, pane), id, false);
}

fn shown(store: &AppStore, id: Uuid) -> &AgentIndicator {
    &store.session(id).unwrap().agent_indicator
}

fn working(store: &AppStore, id: Uuid) -> Option<Vec<StatusPane>> {
    store.session(id).unwrap().active_panes()
}

fn mount_both(store: &mut AppStore, id: Uuid) {
    let session = store.session_mut(id).unwrap();
    session.pane_slot_mut(Left).replace(Box::new(FakeSurface::new("L")));
    session.pane_slot_mut(Right).replace(Box::new(FakeSurface::new("R")));
}

// MARK: - the row

// the incident: codex's turn end in the right pane idled the row while Claude's background shell still ran
#[test]
fn another_panes_turn_end_leaves_the_row_on_the_working_pane() {
    for end in [Completed, Idle] {
        let (mut store, id) = split_session();
        post(&mut store, id, Active, Left);
        post(&mut store, id, end, Right);
        assert_eq!(*shown(&store, id), report(Active, Left), "{end:?}");
        assert_eq!(working(&store, id), Some(vec![Left]));
    }
}

#[test]
fn a_pane_finishing_after_both_started_leaves_the_row_on_the_other() {
    for (first, second, finishing, still) in [
        (Left, Right, Right, Left),
        (Right, Left, Right, Left),
        (Left, Right, Left, Right),
    ] {
        let (mut store, id) = split_session();
        post(&mut store, id, Active, first);
        post(&mut store, id, Active, second);
        post(&mut store, id, Completed, finishing);
        assert_eq!(shown(&store, id).status, Active);
        assert_eq!(shown(&store, id).status_pane, Some(still));
        assert_eq!(working(&store, id), Some(vec![still]));
    }
}

#[test]
fn a_pane_finishing_with_no_other_work_shows_its_completion() {
    let (mut store, id) = split_session();
    post(&mut store, id, Active, Left);
    post(&mut store, id, Completed, Left);
    assert_eq!(shown(&store, id).status, Completed);
    assert_eq!(working(&store, id), Some(vec![]));
}

#[test]
fn a_completion_under_the_other_panes_block_is_not_brought_back_when_the_block_ends() {
    let (mut store, id) = split_session();
    post(&mut store, id, Active, Left);
    post(&mut store, id, Blocked, Right);
    post(&mut store, id, Completed, Left);
    post(&mut store, id, Idle, Right);
    assert_eq!(shown(&store, id).status, Idle);
}

#[test]
fn work_started_under_the_other_panes_block_shows_when_the_block_ends() {
    let (mut store, id) = split_session();
    post(&mut store, id, Blocked, Right);
    post(&mut store, id, Active, Left);
    post(&mut store, id, Idle, Right);
    assert_eq!(*shown(&store, id), report(Active, Left));
}

// MARK: - clears

#[test]
fn a_keystroke_clearing_a_block_shows_the_other_panes_work() {
    let (mut store, id) = split_session();
    post(&mut store, id, Active, Left);
    post(&mut store, id, Blocked, Right);
    assert!(store.clear_status_on_input(
        id,
        Right,
        crate::model::StatusKeystroke::Other,
        crate::model::StatusReset::FirstKey
    ));
    assert_eq!(*shown(&store, id), report(Active, Left));
}

// an Esc in a pane the row did not show left its cancelled turn to come back when the shown pane finished
#[test]
fn an_interrupt_in_a_pane_the_row_does_not_show_ends_that_panes_work() {
    let (mut store, id) = split_session();
    post(&mut store, id, Active, Left);
    post(&mut store, id, Active, Right);
    assert!(store.clear_status_on_input(
        id,
        Left,
        crate::model::StatusKeystroke::Interrupt,
        crate::model::StatusReset::FirstKey
    ));
    assert_eq!(shown(&store, id).status_pane, Some(Right));
    post(&mut store, id, Completed, Right);
    assert_eq!(shown(&store, id).status, Completed);
}

#[test]
fn typing_in_a_pane_the_row_does_not_show_keeps_that_panes_work() {
    let (mut store, id) = split_session();
    post(&mut store, id, Active, Left);
    post(&mut store, id, Active, Right);
    assert!(!store.clear_status_on_input(
        id,
        Left,
        crate::model::StatusKeystroke::Submit,
        crate::model::StatusReset::FirstKey
    ));
    assert_eq!(working(&store, id), Some(vec![Left, Right]));
    assert_eq!(shown(&store, id).status_pane, Some(Right));
}

#[test]
fn a_manual_clear_ends_every_panes_work() {
    let (mut store, id) = split_session();
    post(&mut store, id, Active, Left);
    post(&mut store, id, Active, Right);
    store.clear_status(id, PresentationClearReason::Manual);
    assert_eq!(shown(&store, id).status, Idle);
    assert_eq!(working(&store, id), Some(vec![]));
}

#[test]
fn a_selection_auto_reset_ends_only_the_shown_panes_work() {
    let (mut store, id) = split_session();
    post(&mut store, id, Active, Right);
    let auto_reset = AgentIndicator {
        auto_reset: true,
        ..report(Active, Left)
    };
    store.apply_control_status(auto_reset, id, false);
    store.clear_status(id, PresentationClearReason::Select);
    assert_eq!(*shown(&store, id), report(Active, Right));
}

#[test]
fn reselecting_the_selected_session_ends_only_the_shown_panes_auto_reset_work() {
    let (mut store, id) = split_session();
    store.select_session(Some(id));
    for pane in [Right, Left] {
        let auto_reset = AgentIndicator {
            auto_reset: true,
            ..report(Active, pane)
        };
        store.apply_control_status(auto_reset, id, false);
    }
    store.select_session(Some(id));
    assert_eq!(shown(&store, id).status, Active);
    assert_eq!(shown(&store, id).status_pane, Some(Right));
}

#[test]
fn a_raw_idle_set_ends_every_panes_work() {
    let (mut store, id) = split_session();
    post(&mut store, id, Active, Left);
    store.set_agent_indicator(AgentIndicator::default(), id);
    post(&mut store, id, Completed, Right);
    assert_eq!(shown(&store, id).status, Completed);
    assert_eq!(working(&store, id), Some(vec![]));
}

#[test]
fn a_presenter_selection_ends_only_the_shown_panes_work() {
    let (mut store, id) = split_session();
    post(&mut store, id, Active, Right);
    let auto_reset = AgentIndicator {
        auto_reset: true,
        ..report(Active, Left)
    };
    store.apply_control_status(auto_reset, id, false);
    let clear = PresentationStatusClear {
        reason: Some(PresentationClearReason::Select),
        pane: None,
    };
    store.apply_presenter_clear(clear, id, crate::model::StatusReset::FirstKey);
    assert_eq!(shown(&store, id).status_pane, Some(Right));
}

#[test]
fn a_presenter_interrupt_in_a_pane_the_row_does_not_show_ends_that_panes_work() {
    let (mut store, id) = split_session();
    post(&mut store, id, Active, Left);
    post(&mut store, id, Active, Right);
    let identity = store.session(id).unwrap().pane_identity;
    let clear = PresentationStatusClear {
        reason: Some(PresentationClearReason::Interrupt),
        pane: Some(PresentationPane::Identity(identity)),
    };
    store.apply_presenter_clear(clear, id, crate::model::StatusReset::FirstKey);
    assert_eq!(working(&store, id), Some(vec![Right]));
    assert_eq!(shown(&store, id).status_pane, Some(Right));
}

// MARK: - pane changes

#[test]
fn a_swap_moves_each_panes_work_with_its_terminal() {
    let (mut store, id) = split_session();
    mount_both(&mut store, id);
    post(&mut store, id, Active, Left);
    assert_eq!(store.swap_panes(id), Ok(()));
    post(&mut store, id, Completed, Left);
    assert_eq!(working(&store, id), Some(vec![Right]));
    assert_eq!(*shown(&store, id), report(Active, Right));
}

#[test]
fn closing_the_split_leaves_the_left_panes_work_on_the_row() {
    let (mut store, id) = split_session();
    post(&mut store, id, Active, Left);
    post(&mut store, id, Active, Right);
    store.close_split(id);
    assert_eq!(*shown(&store, id), report(Active, Left));
    assert_eq!(working(&store, id), Some(vec![Left]));
}

#[test]
fn a_primary_exit_promotes_the_splits_work_with_it() {
    let (mut store, id) = split_session();
    mount_both(&mut store, id);
    post(&mut store, id, Active, Right);
    post(&mut store, id, Active, Left);
    assert_eq!(store.close_primary_pane(id), PrimaryPaneExit::Promoted);
    assert_eq!(*shown(&store, id), report(Active, Left));
    assert_eq!(working(&store, id), Some(vec![Left]));
}

#[test]
fn a_parent_respawn_ends_both_panes_work_and_keeps_the_scratchs() {
    let mut store = AppStore::new();
    let workspace = store.add_workspace("work");
    let parent = add(&mut store, workspace, "/start");
    store
        .add_companion(parent, CompanionOptions::default(), "/home/u")
        .unwrap();
    store.toggle_split(parent, None);
    for pane in [Scratch, Right, Left] {
        store.apply_control_status(
            AgentIndicator {
                status: Active,
                status_pane: Some(pane),
                ..AgentIndicator::default()
            },
            parent,
            false,
        );
    }
    store
        .session_mut(parent)
        .unwrap()
        .pane_slot_mut(Left)
        .replace(Box::new(FakeSurface::new("L")));
    assert_eq!(
        store.close_primary_pane_at(parent, Instant::now()),
        PrimaryPaneExit::Respawned
    );
    let expected = AgentIndicator {
        status: Active,
        status_pane: Some(Scratch),
        ..AgentIndicator::default()
    };
    assert_eq!(*shown(&store, parent), expected);
    assert_eq!(working(&store, parent), Some(vec![Scratch]));
}

// MARK: - an attached row

/// A split row attached from an origin whose left and right panes are `remote.0` and `remote.1`.
fn attached_split() -> (AppStore, Uuid, (Uuid, Uuid)) {
    let mut store = AppStore::new();
    let workspace = store.add_workspace("work");
    let spec = NewSession {
        remote_host: Some("origin".to_owned()),
        ..NewSession::at_cwd("/tmp")
    };
    let id = store.add_session(workspace, spec).unwrap();
    store.toggle_split(id, None);
    let session = store.session(id).unwrap();
    let (left, right) = (session.pane_identity, session.split_pane_identity.unwrap());
    let remote = (Uuid::new_v4(), Uuid::new_v4());
    let daemons = HashMap::from([(left, daemon_name(remote.0)), (right, daemon_name(remote.1))]);
    store.bind_remote(RemoteBinding::new("ORIGIN", daemons, Some(1), None), id);
    (store, id, remote)
}

fn origin(status: AgentStatus, pane: Uuid, active_panes: Option<Vec<Uuid>>) -> PresentationStatus {
    PresentationStatus {
        status,
        blink: false,
        color: None,
        shape: None,
        pane: Some(PresentationPane::Identity(pane)),
        changed_at: None,
        auto_reset: None,
        active_panes: active_panes.map(|panes| panes.into_iter().map(PresentationPane::Identity).collect()),
    }
}

#[test]
fn the_origins_working_panes_read_back_on_the_row_mirroring_it() {
    let (mut store, id, remote) = attached_split();
    store.apply_remote_status(Some(&origin(Active, remote.0, Some(vec![remote.1, remote.0]))), id);
    assert_eq!(working(&store, id), Some(vec![Left, Right]));
    store.apply_remote_status(Some(&origin(Active, remote.0, None)), id);
    assert_eq!(working(&store, id), None);
    store.apply_remote_status(None, id);
    assert_eq!(working(&store, id), Some(vec![]));
}

// local pane work left under a live origin status came back when a later local write ended the origin's glyph
#[test]
fn a_live_origin_status_replaces_this_machines_pane_work() {
    let (mut store, id, remote) = attached_split();
    post(&mut store, id, Active, Left);
    post(&mut store, id, Active, Right);
    store.apply_remote_status(Some(&origin(Completed, remote.0, None)), id);
    post(&mut store, id, Idle, Left);
    assert_eq!(shown(&store, id).status, Idle);
    assert_eq!(working(&store, id), Some(vec![]));
}

#[test]
fn losing_the_stream_withdraws_the_origins_working_panes() {
    let (mut store, id, remote) = attached_split();
    store.set_remote_connection(RemoteConnection::Connected, id);
    store.apply_remote_status(Some(&origin(Active, remote.0, Some(vec![remote.0]))), id);
    store.set_remote_connection(RemoteConnection::Failed("gone".to_owned()), id);
    assert_eq!(working(&store, id), Some(vec![]));
    assert_eq!(shown(&store, id).status, Idle);
}

#[test]
fn losing_the_stream_leaves_this_machines_own_work_on_the_row() {
    let (mut store, id, remote) = attached_split();
    store.set_remote_connection(RemoteConnection::Connected, id);
    store.apply_remote_status(Some(&origin(Blocked, remote.0, Some(vec![]))), id);
    store.apply_control_status(
        AgentIndicator {
            status: Active,
            status_pane: Some(Scratch),
            ..AgentIndicator::default()
        },
        id,
        false,
    );
    store.set_remote_connection(RemoteConnection::Failed("gone".to_owned()), id);
    assert_eq!(shown(&store, id).status, Active);
    assert_eq!(shown(&store, id).status_pane, Some(Scratch));
    assert_eq!(working(&store, id), Some(vec![Scratch]));
}

#[test]
fn a_local_report_under_the_origins_block_reads_back() {
    for (report_status, expected) in [(Active, vec![Right]), (Completed, vec![])] {
        let (mut store, id, remote) = attached_split();
        let listed = if report_status == Active {
            vec![]
        } else {
            vec![remote.1]
        };
        store.apply_remote_status(Some(&origin(Blocked, remote.0, Some(listed))), id);
        post(&mut store, id, report_status, Right);
        assert_eq!(shown(&store, id).status, Blocked);
        assert_eq!(working(&store, id), Some(expected), "{report_status:?}");
    }
}

#[test]
fn this_machines_own_scratch_finishing_keeps_the_origins_work_shown() {
    for end in [Completed, Idle] {
        for lists in [true, false] {
            let (mut store, id, remote) = attached_split();
            let listed = lists.then(|| vec![remote.0]);
            store.apply_remote_status(Some(&origin(Active, remote.0, listed)), id);
            post(&mut store, id, end, Scratch);
            assert_eq!(shown(&store, id).status, Active);
            assert_eq!(shown(&store, id).status_pane, Some(Left));
            assert_eq!(working(&store, id), lists.then(|| vec![Left]), "{end:?} {lists}");
        }
    }
}

#[test]
fn the_origins_working_panes_follow_a_swap_here() {
    let (mut store, id, remote) = attached_split();
    mount_both(&mut store, id);
    store.apply_remote_status(Some(&origin(Active, remote.1, Some(vec![remote.1]))), id);
    assert_eq!(store.swap_panes(id), Ok(()));
    assert_eq!(shown(&store, id).status_pane, Some(Left));
    assert_eq!(working(&store, id), Some(vec![Left]));
}

// an Esc in a pane the glyph did not stand for stayed here, and the origin kept that pane's cancelled work
#[test]
fn an_interrupt_in_a_pane_the_glyph_does_not_stand_for_goes_to_the_origin() {
    let (mut store, id, remote) = attached_split();
    store.apply_remote_status(Some(&origin(Active, remote.0, None)), id);
    let target = store.status_keystroke_target(id, Right, crate::model::StatusKeystroke::Interrupt);
    assert_eq!(target, Some((PresentationPane::Identity(remote.1), false)));
    assert_eq!(
        store.status_keystroke_target(id, Right, crate::model::StatusKeystroke::Other),
        None
    );
}

#[test]
fn an_interrupt_goes_to_the_origin_when_the_glyph_stands_for_a_pane_with_no_counterpart_here() {
    let (mut store, id, remote) = attached_split();
    let mut scratch = origin(Blocked, remote.0, None);
    scratch.pane = Some(PresentationPane::Scratch);
    store.apply_remote_status(Some(&scratch), id);
    let target = store.status_keystroke_target(id, Left, crate::model::StatusKeystroke::Interrupt);
    assert_eq!(target, Some((PresentationPane::Identity(remote.0), false)));
    assert_eq!(
        store.status_keystroke_target(id, Left, crate::model::StatusKeystroke::Other),
        None
    );
}

#[test]
fn a_manual_clear_on_an_attached_row_asks_the_origin() {
    let (mut store, id, remote) = attached_split();
    store.apply_remote_status(Some(&origin(Active, remote.0, Some(vec![remote.0]))), id);
    store.clear_status(id, PresentationClearReason::Manual);
    let frames = store.take_origin_frames();
    assert!(matches!(frames.as_slice(), [(_, Body::StatusClear(_))]), "{frames:?}");
    assert_eq!(shown(&store, id).status, Idle);
}

#[test]
fn an_unknown_session_changes_nothing() {
    let (mut store, id) = split_session();
    post(&mut store, id, Active, Left);
    let gone = Uuid::new_v4();
    assert_eq!(
        store.apply_control_status(report(Completed, Right), gone, false),
        crate::model::StatusWriteResult::Applied
    );
    store.clear_status(gone, PresentationClearReason::Manual);
    assert!(!store.clear_status_on_input(
        gone,
        Left,
        crate::model::StatusKeystroke::Interrupt,
        crate::model::StatusReset::FirstKey
    ));
    assert_eq!(*shown(&store, id), report(Active, Left));
}

#[test]
fn a_local_report_under_the_block_of_an_origin_that_lists_no_panes_reads_back_none() {
    let (mut store, id, remote) = attached_split();
    store.apply_remote_status(Some(&origin(Blocked, remote.0, None)), id);
    post(&mut store, id, Active, Right);
    assert_eq!(shown(&store, id).status, Blocked);
    assert_eq!(working(&store, id), None);
}

#[test]
fn the_origins_working_scratch_reads_back_once_attached_here() {
    let (mut store, id, remote) = attached_split();
    let scratch = Uuid::new_v4();
    let mut status = origin(Active, remote.0, None);
    status.active_panes = Some(vec![PresentationPane::Scratch, PresentationPane::Identity(remote.0)]);
    store.apply_remote_status(Some(&status), id);
    assert_eq!(working(&store, id), Some(vec![Left]));
    store.session_mut(id).unwrap().catalog_scratch = Some(crate::model::CatalogScratchMark {
        identity: scratch,
        shown: false,
    });
    assert_eq!(working(&store, id), Some(vec![Left, Scratch]));
    status.active_panes = Some(vec![PresentationPane::Identity(scratch)]);
    status.pane = Some(PresentationPane::Identity(scratch));
    store.apply_remote_status(Some(&status), id);
    assert_eq!(working(&store, id), Some(vec![Scratch]));
    assert_eq!(shown(&store, id).status_pane, Some(Scratch));
}
