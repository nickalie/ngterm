//! A desktop app's window served as a remote window (upstream's `ControlServerMacCatalogTests`,
//! `WindowLibraryOriginCatalogTests`, `OriginCatalogTests` and the window cases of `WindowLibraryRecentClosedTests`):
//! the hello's window, the rows once their panes run, operations run in their window, and its own Recent Closed.

use std::rc::Rc;

use ngterm_proto::command::{CatalogCmd, RecentCmd, SessionCmd, WindowCmd, WorkspaceCmd};
use ngterm_proto::{Args, CatalogReceipt, Command, Response};
use uuid::Uuid;

use super::catalog_receipts::receipt_of;
use super::catalog_served::{Wire, adopt, entry};
use super::live::{Live, live_with};
use super::{answered_id, args, wire};
use crate::catalog::frames::{CatalogChange, CatalogFrame, Lifecycle};
use crate::catalog::operations::outcome;
use crate::commands::panes::PaneReport;
use crate::live::daemon_name;
use crate::live::lead::LeadNotice;
use crate::persist::RestoreMode;

const HOST: &str = "box";

/// A Live desktop core serving its windows, its first session's left pane running.
fn origin(extra: usize) -> Live {
    let mut live = live_with(extra, RestoreMode::Live);
    live.fixture.core.serve_origin_windows(HOST.to_owned(), None);
    run(&live, live.left);
    live
}

fn run(live: &Live, pane: Uuid) {
    live.host.insert(daemon_name(pane), "");
}

fn hello(live: &mut Live, window: Option<&str>) -> Rc<Wire> {
    let (serial, stream) = adopt(&mut live.fixture);
    let opening = match window {
        Some(window) => format!(r#"{{"kind":"hello","hello":{{"version":1,"window":"{window}"}}}}"#),
        None => r#"{"kind":"hello","hello":{"version":1}}"#.to_owned(),
    };
    live.fixture.core.catalog_line(serial, opening.as_bytes());
    stream
}

fn subscribed(live: &mut Live) -> Rc<Wire> {
    let window = wire(live.fixture.window);
    assert_eq!(
        live.fixture
            .send(Command::Catalog(CatalogCmd::Subscribe), None, Args::default()),
        Response::success()
    );
    hello(live, Some(&window))
}

fn refusal(stream: &Wire) -> Option<(String, bool)> {
    stream.frames().into_iter().find_map(|frame| match frame {
        CatalogFrame::Refused { reason, r#final } => Some((reason, r#final)),
        _ => None,
    })
}

fn epoch(live: &Live) -> String {
    live.fixture.core.remote.respawns.epoch().to_owned()
}

/// Sends `cmd` with an operation id and this run's epoch to the fixture's window, then commits.
fn operate(live: &mut Live, cmd: Command, target: Option<&str>, mut base: Args, op: &str) -> Response {
    base.op_id = Some(op.to_owned());
    base.epoch = Some(epoch(live));
    base.window = Some(wire(live.fixture.window));
    let response = live.fixture.send(cmd, target, base);
    let _ = live.fixture.core.commit();
    response
}

fn outcome_of(response: &Response) -> Option<String> {
    receipt_of(response).map(|receipt: CatalogReceipt| receipt.outcome)
}

/// Upstream's `testAHelloForAWindowGetsItsCatalogAndARowOnceItsPaneRuns`.
#[test]
fn a_hello_for_a_window_gets_its_catalog_and_a_row_once_its_pane_runs() {
    let mut live = origin(1);
    let waiting = live.fixture.sessions[1];
    let stream = subscribed(&mut live);
    let frames = stream.frames();
    let CatalogFrame::Hello(answer) = &frames[0] else {
        panic!("no hello: {frames:?}")
    };
    assert_eq!(answer.versions.as_ref().and_then(|versions| versions.live), Some(true));
    let snapshot = stream.snapshot();
    assert_eq!(snapshot.catalog_id, live.fixture.window);
    let row = entry(&snapshot, live.session);
    assert_eq!(row.panes.len(), 1);
    assert_eq!(row.panes[0].held, None);
    // a row whose pane has not started yet is left out, never listed paneless
    assert!(snapshot.session(waiting).is_none());

    let pane = live.fixture.store().session(waiting).unwrap().pane_identity;
    let added = |stream: &Wire| {
        stream.frames().iter().any(|frame| {
            matches!(frame, CatalogFrame::Delta { change: CatalogChange::SessionAdded { session, .. }, .. }
                if session.fields.id == waiting)
        })
    };
    let _ = live.fixture.core.commit();
    run(&live, pane);
    let _ = live.fixture.core.commit();
    assert!(!added(&stream), "nothing told the origin the pane runs");
    // the pane's attach reports its lead, which rereads the panes
    let attach = format!("{}nonce:follower:1", LeadNotice::PREFIX);
    let _ = live
        .fixture
        .core
        .report_pane(waiting, "token", &PaneReport::Title(attach));
    let _ = live.fixture.core.commit();
    assert!(added(&stream));
}

/// Upstream's `aHeldPaneStillCountsAsTheRowsPane`: a listed row whose panes stop keeps them, held, and ends.
#[test]
fn a_listed_row_whose_pane_stops_keeps_it_held_and_ends() {
    let mut live = origin(0);
    let stream = subscribed(&mut live);
    assert_eq!(
        entry(&stream.snapshot(), live.session).fields.lifecycle,
        Lifecycle::Live
    );
    let _ = ngterm_host::SessionHost::kill(&*live.host, &daemon_name(live.left), true);
    live.fixture.core.read_origin_evidence();
    let snapshot = live.fixture.core.origin_source(live.fixture.window).unwrap();
    let row = entry(&snapshot, live.session);
    assert_eq!(row.panes[0].held, Some(true));
    assert_eq!(row.fields.lifecycle, Lifecycle::Ended);
}

/// Upstream's `testWithoutLiveSessionsAHelloIsRefusedForGood` and `withoutLiveSessionsEveryWindowIsRefusedForGood`.
#[test]
fn without_live_sessions_a_hello_is_refused_for_good() {
    let mut live = live_with(0, RestoreMode::None);
    live.fixture.core.serve_origin_windows(HOST.to_owned(), None);
    let subscribe = live
        .fixture
        .send(Command::Catalog(CatalogCmd::Subscribe), None, Args::default());
    assert_eq!(subscribe, Response::success());
    let window = wire(live.fixture.window);
    let stream = hello(&mut live, Some(&window));
    assert_eq!(
        refusal(&stream),
        Some((
            "box does not run Live sessions, which a remote window needs".to_owned(),
            true
        ))
    );
    let target = wire(live.session);
    let rename = operate(
        &mut live,
        Command::Session(SessionCmd::Rename),
        Some(&target),
        args(|a| a.name = Some("x".into())),
        "op-1",
    );
    assert_eq!(
        rename.error.as_deref(),
        Some("box does not run Live sessions, which a remote window needs")
    );
    assert!(receipt_of(&rename).is_none());
}

/// Upstream's `aHelloWithoutAWindowIsRefusedForGood` and `anUnknownWindowIsRefusedForGood`.
#[test]
fn a_hello_naming_no_window_or_an_unknown_one_is_refused_for_good() {
    let mut live = origin(0);
    assert_eq!(
        refusal(&hello(&mut live, None)),
        Some(("the request names no window on box".to_owned(), true))
    );
    let unknown = Uuid::new_v4();
    assert_eq!(
        refusal(&hello(&mut live, Some(&wire(unknown)))),
        Some((format!("box has no window {}", wire(unknown)), true))
    );
}

/// Upstream's `testClosingTheWindowEndsItsStreamAndReopeningKeepsItsReceipts` (the close) and
/// `aClosedWindowIsRefusedUntilItReopens`.
#[test]
fn closing_the_window_ends_its_stream_with_a_refusal_the_viewer_retries() {
    let mut live = origin(0);
    let window = live.fixture.window;
    let other = live.fixture.core.library_mut().new_window(Some("other"));
    let name = live.fixture.core.library().window_name(Some(window));
    let stream = subscribed(&mut live);
    let close = live
        .fixture
        .send(Command::Window(WindowCmd::Close), Some(&wire(window)), Args::default());
    assert!(close.ok, "{close:?}");
    let _ = live.fixture.core.commit();
    assert_eq!(
        refusal(&stream),
        Some((format!("window {name} is closed on box"), false))
    );
    let again = hello(&mut live, Some(&wire(window)));
    assert_eq!(
        refusal(&again),
        Some((format!("window {name} is closed on box"), false))
    );
    assert!(live.fixture.core.library().is_open(other));
}

/// Upstream's `testAnOperationBeforeAnySubscribeRunsInItsWindowWithAReceipt` and
/// `testCatalogOpAnswersARecordedOperationForItsWindow`.
#[test]
fn an_operation_before_any_subscribe_runs_in_its_window_with_a_receipt() {
    let mut live = origin(0);
    let target = wire(live.session);
    let rename = operate(
        &mut live,
        Command::Session(SessionCmd::Rename),
        Some(&target),
        args(|a| a.name = Some("renamed".into())),
        "op-rename",
    );
    assert!(rename.ok, "{rename:?}");
    assert_eq!(outcome_of(&rename).as_deref(), Some(outcome::APPLIED));
    assert_eq!(
        live.fixture.store().session(live.session).unwrap().display_name(),
        "renamed"
    );

    let lookup = live.fixture.send(
        Command::Catalog(CatalogCmd::Op),
        Some("op-rename"),
        args(|a| a.window = Some(wire(live.fixture.window))),
    );
    assert_eq!(receipt_of(&lookup), receipt_of(&rename));
    let elsewhere = live
        .fixture
        .send(Command::Catalog(CatalogCmd::Op), Some("op-rename"), Args::default());
    assert_eq!(elsewhere.error.as_deref(), Some("the request names no window on box"));
}

/// Upstream's `testAnOperationOnAnotherWindowsRowIsRefused` and `aRowOfAnotherWindowIsRefused`.
#[test]
fn an_operation_on_another_windows_row_is_a_refused_receipt() {
    let mut live = origin(0);
    let window = live.fixture.window;
    let other = live.fixture.core.library_mut().new_window(Some("other"));
    let foreign = live
        .fixture
        .core
        .library()
        .store(other)
        .unwrap()
        .sessions()
        .next()
        .unwrap()
        .id();
    live.fixture.core.library_mut().set_frontmost(Some(window));
    let target = wire(foreign);
    let rename = operate(
        &mut live,
        Command::Session(SessionCmd::Rename),
        Some(&target),
        args(|a| a.name = Some("x".into())),
        "op-foreign",
    );
    assert_eq!(outcome_of(&rename).as_deref(), Some(outcome::REFUSED));
    assert_eq!(
        rename.error.as_deref(),
        Some(format!("no session {} in this window", wire(foreign)).as_str())
    );
    assert_ne!(
        live.fixture
            .core
            .library()
            .store(other)
            .unwrap()
            .session(foreign)
            .unwrap()
            .display_name(),
        "x"
    );
}

/// Upstream's `testANewSessionAnswersWithItsIdAndLeavesTheSelectionAlone` and `testANewWorkspaceIsAppliedAtOnce`.
#[test]
fn a_new_session_or_workspace_from_a_viewer_leaves_the_selection_alone() {
    let mut live = origin(0);
    let selected = live.fixture.selected();
    let made = operate(
        &mut live,
        Command::Session(SessionCmd::New),
        None,
        Args::default(),
        "op-new",
    );
    assert!(made.ok, "{made:?}");
    assert!(answered_id(&made).is_some());
    assert_eq!(live.fixture.selected(), selected);
    let workspace = operate(
        &mut live,
        Command::Workspace(WorkspaceCmd::New),
        None,
        args(|a| a.name = Some("made".into())),
        "op-ws",
    );
    assert_eq!(outcome_of(&workspace).as_deref(), Some(outcome::APPLIED));
    assert_eq!(live.fixture.selected(), selected);
    assert!(!live.fixture.store().focus().enabled());
}

/// Upstream's `testASplitFromAnotherMacLeavesTheOriginsPaneFocus`.
#[test]
fn a_split_from_a_viewer_takes_no_focus() {
    let mut live = origin(0);
    let target = wire(live.session);
    let split = operate(
        &mut live,
        Command::Session(SessionCmd::Split),
        Some(&target),
        args(|a| a.mode = Some("on".into())),
        "op-split",
    );
    assert!(split.ok, "{split:?}");
    let session = live.fixture.store().session(live.session).unwrap();
    assert!(session.split.exists);
    assert!(!session.split.focused);
}

/// Upstream's `testAWorkspaceDeleteWithoutATargetIsRefused` and `aTargetedOperationWithoutATargetIsRefused`.
#[test]
fn a_targeted_operation_without_a_target_is_refused() {
    let mut live = origin(0);
    let delete = operate(
        &mut live,
        Command::Workspace(WorkspaceCmd::Delete),
        None,
        Args::default(),
        "op-del",
    );
    assert_eq!(outcome_of(&delete).as_deref(), Some(outcome::REFUSED));
    assert_eq!(
        delete.error.as_deref(),
        Some("workspace.delete from a remote window names its target")
    );
    assert_eq!(live.fixture.store().workspaces().len(), 1);
}

/// Upstream's `testUndoAndRecentClosedFromAnotherMacLeaveTheOriginSelectionAlone`, `aWindowReopensItsEntryIntoItself`
/// and `anotherWindowsEntryIsNotFound`.
#[test]
fn undo_and_recent_open_from_a_viewer_stay_in_their_window_and_leave_the_selection_alone() {
    let mut live = origin(1);
    let closed = live.fixture.sessions[1];
    live.fixture.store_mut().unwrap().select_session(Some(live.session));
    let close = live.fixture.send(
        Command::Session(SessionCmd::Close),
        Some(&wire(closed)),
        args(|a| a.undoable = Some(true)),
    );
    let undo_id = close.result.as_ref().unwrap()["undoID"].as_str().unwrap().to_owned();
    let undo = operate(
        &mut live,
        Command::Session(SessionCmd::Undo),
        Some(&undo_id),
        Args::default(),
        "op-undo",
    );
    assert!(undo.ok, "{undo:?}");
    assert!(live.fixture.store().session(closed).is_some());
    assert_eq!(live.fixture.selected(), Some(live.session));

    let hard = live.fixture.send(
        Command::Session(SessionCmd::Close),
        Some(&wire(closed)),
        Args::default(),
    );
    let recent_id = hard.result.as_ref().unwrap()["recentID"].as_str().unwrap().to_owned();
    let reopen = operate(
        &mut live,
        Command::Recent(RecentCmd::Open),
        Some(&recent_id),
        Args::default(),
        "op-open",
    );
    assert!(reopen.ok, "{reopen:?}");
    let restored = &reopen.result.as_ref().unwrap()["recentOpen"]["restored"];
    assert_eq!(restored, &serde_json::json!([wire(closed)]));
    assert_eq!(live.fixture.selected(), Some(live.session));
}

/// Upstream's `aCloseRecordsTheWindowThatClosedIt`, `aWindowListsOnlyItsOwnEntries` and
/// `testARecentClearFromAnotherMacEmptiesOnlyItsWindow`.
#[test]
fn a_windows_recent_closed_lists_and_clears_only_its_own_entries() {
    let mut live = origin(1);
    let window = live.fixture.window;
    let other = live.fixture.core.library_mut().new_window(Some("other"));
    let foreign = live
        .fixture
        .core
        .library()
        .store(other)
        .unwrap()
        .sessions()
        .next()
        .unwrap()
        .id();
    for (row, home) in [(live.fixture.sessions[1], window), (foreign, other)] {
        let close = live.fixture.send(
            Command::Session(SessionCmd::Close),
            Some(&wire(row)),
            args(|a| a.window = Some(wire(home))),
        );
        assert!(close.ok, "{close:?}");
    }
    let items = live.fixture.core.library().recent_closed_items();
    let windows: Vec<_> = items.iter().map(|item| item.window).collect();
    assert_eq!(windows, [Some(other), Some(window)]);
    let snapshot = live.fixture.core.origin_source(window).unwrap();
    assert_eq!(snapshot.recent.as_ref().map(Vec::len), Some(1));

    let clear = operate(
        &mut live,
        Command::Recent(RecentCmd::Clear),
        None,
        Args::default(),
        "op-clear",
    );
    assert!(clear.ok, "{clear:?}");
    let left: Vec<_> = live
        .fixture
        .core
        .library()
        .recent_closed_items()
        .iter()
        .map(|item| item.window)
        .collect();
    assert_eq!(left, [Some(other)]);
}

/// Upstream's `testAWindowNobodyMirrorsReportsNoViewers`: `window.list` and `tree` count the viewers.
#[test]
fn a_window_reports_how_many_viewers_mirror_it() {
    let mut live = origin(0);
    let window = wire(live.fixture.window);
    let viewers = |live: &mut Live| {
        let list = live
            .fixture
            .send(Command::Window(WindowCmd::List), None, Args::default());
        let tree = live.fixture.send(Command::Tree, None, Args::default());
        (
            list.result.unwrap()["windows"][0].get("catalogViewers").cloned(),
            tree.result.unwrap()["tree"].get("catalogViewers").cloned(),
        )
    };
    assert_eq!(viewers(&mut live), (None, None));
    let _first = hello(&mut live, Some(&window));
    let _second = hello(&mut live, Some(&window));
    assert_eq!(
        viewers(&mut live),
        (Some(serde_json::json!(2)), Some(serde_json::json!(2)))
    );
}

/// Upstream's `testVersionAdvertisesTheMacCatalog` and `testVersionSaysWhenLiveSessionsAreOff`.
#[test]
fn version_advertises_the_window_catalog_and_whether_live_sessions_run() {
    let mut live = origin(0);
    let version = live.fixture.send(Command::Version, None, Args::default());
    let result = version.result.unwrap();
    assert_eq!(result["macCatalog"]["live"], serde_json::json!(true));
    assert!(result.get("versions").is_none());

    let mut off = live_with(0, RestoreMode::None);
    off.fixture.core.serve_origin_windows(HOST.to_owned(), None);
    let version = off.fixture.send(Command::Version, None, Args::default());
    assert_eq!(version.result.unwrap()["macCatalog"]["live"], serde_json::json!(false));

    let plain = live_with(0, RestoreMode::Live);
    let mut plain = plain;
    let version = plain.fixture.send(Command::Version, None, Args::default());
    assert!(version.result.unwrap().get("macCatalog").is_none());
}

/// Upstream's `testASubscribeWhosePaneReadFailsIsRefusedForARetry`.
#[test]
fn a_subscribe_whose_pane_read_fails_is_refused() {
    let mut live = origin(0);
    live.host.fail_list("down");
    let subscribe = live
        .fixture
        .send(Command::Catalog(CatalogCmd::Subscribe), None, Args::default());
    assert_eq!(subscribe.error.as_deref(), Some("box could not list its sessions"));
}

/// A core serving no catalog refuses an operation id before the command runs.
#[test]
fn a_core_serving_no_windows_refuses_an_operation_id() {
    let mut live = live_with(0, RestoreMode::Live);
    let target = wire(live.session);
    let rename = operate(
        &mut live,
        Command::Session(SessionCmd::Rename),
        Some(&target),
        args(|a| a.name = Some("x".into())),
        "op-1",
    );
    assert_eq!(
        rename.error.as_deref(),
        Some("operation receipts are not taken by this ngterm")
    );
    assert_ne!(live.fixture.store().session(live.session).unwrap().display_name(), "x");
}

/// Upstream's `holdOriginRestart` and `originPaneConfirmed` (`b374388f`): a pane whose shell a restart replaces stays
/// listed running through the gap, and a confirmed new shell is listed before the next read.
#[test]
fn a_restarting_pane_stays_running_and_a_confirmed_one_is_listed_at_once() {
    let mut live = origin(0);
    let window = live.fixture.window;
    let daemon = daemon_name(live.left);
    let _ = ngterm_host::SessionHost::kill(&*live.host, &daemon, true);
    let token = wire(live.left);
    live.fixture.core.live.restarting.lock().unwrap().insert(token.clone());
    live.fixture.core.read_origin_evidence();
    let held = |live: &mut Live| {
        let snapshot = live.fixture.core.origin_source(window).unwrap();
        entry(&snapshot, live.session).panes[0].held
    };
    assert_eq!(held(&mut live), None, "the restart holds the pane running");

    live.fixture.core.live.restarting.lock().unwrap().remove(&token);
    live.fixture.core.read_origin_evidence();
    assert_eq!(held(&mut live), Some(true));
    live.fixture.core.publish_respawn(live.session, daemon);
    assert_eq!(
        held(&mut live),
        None,
        "the confirmed shell runs before any read lists it"
    );
}

/// A running scratch is listed on its row, and an operation pinned to another scratch is refused.
#[test]
fn a_running_scratch_is_listed_and_pins_the_rows_operations() {
    let mut live = origin(0);
    let scratch = Uuid::new_v4();
    live.fixture
        .store_mut()
        .and_then(|store| store.session_mut(live.session))
        .unwrap()
        .live_scratch_identity = Some(scratch);
    run(&live, scratch);
    live.fixture.core.read_origin_evidence();
    let snapshot = live.fixture.core.origin_source(live.fixture.window).unwrap();
    let listed = entry(&snapshot, live.session)
        .fields
        .scratch
        .as_ref()
        .map(|shown| shown.pane.identity);
    assert_eq!(listed, Some(scratch));

    let target = wire(live.session);
    let seen = wire(scratch);
    let kept = operate(
        &mut live,
        Command::Session(SessionCmd::Rename),
        Some(&target),
        args(|a| {
            a.name = Some("kept".into());
            a.scratch = Some(seen);
        }),
        "op-kept",
    );
    assert_eq!(outcome_of(&kept).as_deref(), Some(outcome::APPLIED), "{kept:?}");
    let stale = operate(
        &mut live,
        Command::Session(SessionCmd::Rename),
        Some(&target),
        args(|a| {
            a.name = Some("stale".into());
            a.scratch = Some("NONE".into());
        }),
        "op-stale",
    );
    assert_eq!(
        stale.error.as_deref(),
        Some("the session's scratch changed; take the catalog again")
    );
}

/// A window's receipts are kept in that window's own file in the state directory.
#[test]
fn a_windows_receipts_are_kept_in_its_own_file() {
    let state = tempfile::tempdir().unwrap();
    let mut live = live_with(0, RestoreMode::Live);
    live.fixture
        .core
        .serve_origin_windows(HOST.to_owned(), Some(state.path()));
    run(&live, live.left);
    let target = wire(live.session);
    let rename = operate(
        &mut live,
        Command::Session(SessionCmd::Rename),
        Some(&target),
        args(|a| a.name = Some("renamed".into())),
        "op-kept-on-disk",
    );
    assert_eq!(outcome_of(&rename).as_deref(), Some(outcome::APPLIED), "{rename:?}");
    let file = state.path().join(format!(
        "catalog-operations-{}.json",
        crate::pane_env::uuid_string(live.fixture.window)
    ));
    let written = std::fs::read_to_string(&file).unwrap();
    assert!(written.contains("op-kept-on-disk"), "{written}");
}
