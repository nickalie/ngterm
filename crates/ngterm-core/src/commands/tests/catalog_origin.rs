//! A desktop app's window served as a remote window (upstream's `ControlServerMacCatalogTests`,
//! `WindowLibraryOriginCatalogTests`, `OriginCatalogTests` and the window cases of `WindowLibraryRecentClosedTests`):
//! the hello's window, the rows once their panes run, operations run in their window, and its own Recent Closed.

use std::rc::Rc;
use std::sync::{Arc, Mutex};

use ngterm_host::fakes::{FakeProcessLauncher, run_alone};
use ngterm_proto::command::{CatalogCmd, RecentCmd, SessionCmd, WindowCmd, WorkspaceCmd};
use ngterm_proto::{Args, CatalogReceipt, Command, Request, Response};
use uuid::Uuid;

use super::catalog_receipts::receipt_of;
use super::catalog_served::{Wire, adopt, entry};
use super::live::{Live, live_with};
use super::{answered_id, args, wire};
use crate::catalog::Feed;
use crate::catalog::frames::{CatalogChange, CatalogFrame, Lifecycle};
use crate::catalog::operations::outcome;
use crate::commands::panes::PaneReport;
use crate::live::daemon_name;
use crate::live::lead::LeadNotice;
use crate::model::Session;
use crate::persist::{RestoreMode, writer};
use crate::{CoreTask, Dispatched, ProcessHost};

const HOST: &str = "box";

/// A Live desktop core serving its windows, its first session's left pane running.
pub(super) fn origin(extra: usize) -> Live {
    let mut live = live_with(extra, RestoreMode::Live);
    live.fixture.core.serve_origin_windows(HOST.to_owned(), None);
    run(&live, live.left);
    live
}

pub(super) fn run(live: &Live, pane: Uuid) {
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

/// A plain viewer of the fixture's window, and one that asked for its rows' activity.
fn viewers(live: &mut Live) -> [Rc<Wire>; 2] {
    let window = wire(live.fixture.window);
    let (serial, activity) = adopt(&mut live.fixture);
    let opening = format!(r#"{{"kind":"hello","hello":{{"version":1,"window":"{window}","activity":true}}}}"#);
    live.fixture.core.catalog_line(serial, opening.as_bytes());
    [hello(live, Some(&window)), activity]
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
    // the pane stops at a held exit, which rereads the panes on the next commit
    let _ = live.fixture.core.pane_held(live.session, &wire(live.left));
    let _ = live.fixture.core.commit();
    let snapshot = live
        .fixture
        .core
        .origin_source(live.fixture.window, Feed::Plain)
        .unwrap();
    let row = entry(&snapshot, live.session);
    assert_eq!(row.panes[0].held, Some(true));
    assert_eq!(row.fields.lifecycle, Lifecycle::Ended);
}

/// Upstream's `aHeldPaneStillCountsAsTheRowsPane` before any viewer came: a program that ended and is still shown lists
/// its row, whichever pane it ran in.
#[test]
fn a_row_whose_program_ended_before_the_first_viewer_is_listed_held() {
    for split in [false, true] {
        let mut live = live_with(0, RestoreMode::Live);
        live.fixture.core.serve_origin_windows(HOST.to_owned(), None);
        let pane = if split { live.split() } else { live.left };
        assert!(subscribed(&mut live).snapshot().session(live.session).is_none());
        let _ = live.fixture.core.pane_held(live.session, &wire(pane));
        let row = entry(&subscribed(&mut live).snapshot(), live.session);
        assert!(row.panes.iter().all(|pane| pane.held == Some(true)), "{row:?}");
        assert_eq!(row.fields.lifecycle, Lifecycle::Ended);
    }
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

/// Upstream's `testCheckedCloseRefusesOperationIDsBeforeResolvingAnOriginCatalog`.
#[test]
fn a_checked_close_refuses_an_operation_id_before_the_window_is_resolved() {
    let mut live = live_with(0, RestoreMode::None);
    live.fixture.core.serve_origin_windows(HOST.to_owned(), None);
    let target = wire(live.session);
    let args = args(|a| {
        a.window = Some(wire(live.fixture.window));
        a.expect_companions = Some(Vec::new());
        a.op_id = Some("test-op".into());
    });
    let reply = live
        .fixture
        .send(Command::Session(SessionCmd::CloseChecked), Some(&target), args);
    assert_eq!(reply, Response::failure("session.close.checked takes no operation id"));
    assert!(live.fixture.store().session(live.session).is_some());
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
    let streams = viewers(&mut live);
    let close = live
        .fixture
        .send(Command::Window(WindowCmd::Close), Some(&wire(window)), Args::default());
    assert!(close.ok, "{close:?}");
    let _ = live.fixture.core.commit();
    for stream in streams {
        assert_eq!(
            refusal(&stream),
            Some((format!("window {name} is closed on box"), false))
        );
    }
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
    assert_eq!(live.fixture.store().named_workspaces().count(), 1);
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
    let snapshot = live.fixture.core.origin_source(window, Feed::Plain).unwrap();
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
    assert_eq!(result["macCatalog"]["statusSince"], serde_json::json!(true));
    assert_eq!(result["macCatalog"]["windows"], serde_json::json!(true));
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

/// Upstream's `testASubscribeWhosePaneReadFailsIsRefusedForARetry`: the read runs at the hello, so the stream is
/// refused for the viewer to retry.
#[test]
fn a_subscribe_whose_pane_read_fails_is_refused() {
    let mut live = origin(0);
    live.host.fail_list("down");
    let stream = subscribed(&mut live);
    assert_eq!(
        refusal(&stream),
        Some(("box could not list its sessions".to_owned(), false))
    );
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
    let restart = live.fixture.core.live.restart_holds.hold(live.left);
    live.fixture.core.request_origin_read();
    let held = |live: &mut Live| {
        let snapshot = live.fixture.core.origin_source(window, Feed::Plain).unwrap();
        entry(&snapshot, live.session).panes[0].held
    };
    assert_eq!(held(&mut live), None, "the restart holds the pane running");

    drop(restart);
    live.fixture.core.request_origin_read();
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
    live.fixture.core.request_origin_read();
    let snapshot = live
        .fixture
        .core
        .origin_source(live.fixture.window, Feed::Plain)
        .unwrap();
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

/// A request with an operation id and this run's epoch for the fixture's window.
fn operation(live: &Live, cmd: Command, target: Option<&str>, op: &str) -> Request {
    Request {
        cmd,
        target: target.map(str::to_owned),
        args: Some(args(|a| {
            a.op_id = Some(op.to_owned());
            a.epoch = Some(epoch(live));
            a.window = Some(wire(live.fixture.window));
        })),
    }
}

/// Upstream's `waitOriginEligible`: a viewer's new session waits for its pane to run, so its receipt is `applied` at
/// the revision that lists the row.
#[test]
fn a_viewers_new_session_is_applied_once_its_pane_runs() {
    let mut live = origin(0);
    let before: Vec<Uuid> = live.fixture.store().sessions().map(Session::id).collect();
    let request = operation(&live, Command::Session(SessionCmd::New), None, "op-new");
    let Dispatched::Pending { resume, .. } = live.fixture.core.begin(&request) else {
        panic!("the creation answered before its pane ran")
    };
    let made = live
        .fixture
        .store()
        .sessions()
        .find(|session| !before.contains(&session.id()))
        .expect("the new row");
    let (made, pane) = (made.id(), made.pane_identity);
    run(&live, pane);
    let resumed = resume(&mut live.fixture.core);
    let response = resumed.finish_now(&mut live.fixture.core);
    assert_eq!(outcome_of(&response).as_deref(), Some(outcome::APPLIED), "{response:?}");
    assert_eq!(answered_id(&response), Some(made));
    let listed = live
        .fixture
        .core
        .origin_source(live.fixture.window, Feed::Plain)
        .unwrap();
    assert!(listed.session(made).is_some());
}

/// Upstream's `serve` once the operation's store is gone: a creation whose window is deleted while it waits for its
/// pane is answered as unsaved, not as a bare success.
#[test]
fn a_creation_whose_window_is_deleted_while_it_waits_is_unsaved() {
    let mut live = origin(0);
    let window = live.fixture.window;
    let _other = live.fixture.core.library_mut().new_window(Some("other"));
    let request = operation(&live, Command::Session(SessionCmd::New), None, "op-deleted");
    let Dispatched::Pending { resume, .. } = live.fixture.core.begin(&request) else {
        panic!("the creation answered before its pane ran")
    };
    let delete = live
        .fixture
        .send(Command::Window(WindowCmd::Delete), Some(&wire(window)), Args::default());
    assert!(delete.ok, "{delete:?}");
    let response = resume(&mut live.fixture.core).finish_now(&mut live.fixture.core);
    assert_eq!(
        response.error.as_deref(),
        Some("the receipt for operation op-deleted could not be saved; ask catalog.op for it"),
        "{response:?}"
    );
}

/// A viewer's new session whose pane never runs gives up after the bound: its receipt is `noop`.
#[test]
fn a_viewers_new_session_whose_pane_never_runs_is_a_noop() {
    let mut live = origin(0);
    let made = operate(
        &mut live,
        Command::Session(SessionCmd::New),
        None,
        Args::default(),
        "op-new",
    );
    assert!(made.ok, "{made:?}");
    assert_eq!(outcome_of(&made).as_deref(), Some(outcome::NOOP));
}

pub(super) type Posted = Arc<Mutex<Vec<CoreTask>>>;

/// Gives the core a way back onto the main loop that queues each task, so a read runs on its worker.
pub(super) fn posting(live: &mut Live) -> Posted {
    let posted: Posted = Arc::default();
    let queue = Arc::clone(&posted);
    live.fixture.core.set_process_host(ProcessHost {
        launcher: Arc::new(FakeProcessLauncher::new()),
        poster: Arc::new(move |task| queue.lock().unwrap().push(task)),
        socket: "/tmp/ngterm-test.sock".to_owned(),
        cli_dir: None,
        path: None,
    });
    posted
}

/// Runs the tasks the worker posted, waiting for the first.
pub(super) fn land(live: &mut Live, posted: &Posted) {
    let mut polls = crate::polls::Polls::new("no read landed");
    while posted.lock().unwrap().is_empty() {
        polls.again();
    }
    let tasks = std::mem::take(&mut *posted.lock().unwrap());
    for task in tasks {
        task(&mut live.fixture.core);
    }
}

/// Upstream reads which panes run off the main actor: a hello waits for its read, and a commit only asks for one.
#[test]
fn reads_of_the_running_panes_land_through_the_main_loop() {
    let mut live = origin(1);
    let posted = posting(&mut live);
    let stream = subscribed(&mut live);
    assert!(stream.frames().is_empty(), "the hello waits for its read");
    land(&mut live, &posted);
    assert!(entry(&stream.snapshot(), live.session).panes[0].held.is_none());

    let waiting = live.fixture.sessions[1];
    let pane = live.fixture.store().session(waiting).unwrap().pane_identity;
    run(&live, pane);
    live.fixture.core.origin_panes_changed();
    let _ = live.fixture.core.commit();
    let listed = |live: &mut Live| {
        let snapshot = live
            .fixture
            .core
            .origin_source(live.fixture.window, Feed::Plain)
            .unwrap();
        snapshot.session(waiting).is_some()
    };
    assert!(!listed(&mut live), "the commit did not read in place");
    land(&mut live, &posted);
    assert!(listed(&mut live));
}

/// A failed read is not retried on each commit: the next one waits for the window's panes to change.
#[test]
fn a_failed_read_is_not_retried_on_each_commit() {
    let mut live = origin(0);
    let _stream = subscribed(&mut live);
    live.host.fail_list("down");
    live.fixture.core.origin_panes_changed();
    let _ = live.fixture.core.commit();
    let landed = live.fixture.core.request_origin_read();
    let _ = live.fixture.core.commit();
    let _ = live.fixture.core.commit();
    assert!(!live.fixture.core.origin_read_landed_by(landed + 1));
}

/// Upstream's `testConvertingFromAnotherMacLeavesTheOriginSelectionAlone`.
#[test]
fn a_conversion_from_a_viewer_leaves_the_selection_and_focus_alone() {
    let mut live = origin(1);
    let other = live.fixture.sessions[1];
    run(&live, live.fixture.store().session(other).unwrap().pane_identity);
    live.fixture.store_mut().unwrap().select_session(Some(other));
    live.fixture.core.clear_pane_focus_requests();
    let target = wire(live.session);
    let convert = operate(
        &mut live,
        Command::Session(SessionCmd::CompanionConvert),
        Some(&target),
        Args::default(),
        "op-convert",
    );
    assert!(convert.ok, "{convert:?}");
    assert!(
        live.fixture
            .store()
            .session(live.session)
            .unwrap()
            .parent_id()
            .is_some()
    );
    assert_eq!(live.fixture.selected(), Some(other));
    assert!(!live.fixture.core.pane_focus_requested(live.session));
}

/// Upstream's `testClearFlaggedFromAnotherMacClearsTheWindowsFlags`: `session.flag --mode clear` names no row.
#[test]
fn clear_flagged_from_a_viewer_clears_the_windows_flags() {
    let mut live = origin(0);
    let target = wire(live.session);
    let flag = operate(
        &mut live,
        Command::Session(SessionCmd::Flag),
        Some(&target),
        args(|a| a.mode = Some("on".into())),
        "op-flag",
    );
    assert!(flag.ok, "{flag:?}");
    assert!(live.fixture.store().session(live.session).unwrap().flagged);
    let clear = operate(
        &mut live,
        Command::Session(SessionCmd::Flag),
        None,
        args(|a| a.mode = Some("clear".into())),
        "op-clear",
    );
    assert_eq!(outcome_of(&clear).as_deref(), Some(outcome::APPLIED), "{clear:?}");
    assert!(!live.fixture.store().session(live.session).unwrap().flagged);
}

/// Upstream's `testClosingTheWindowEndsItsStreamAndReopeningKeepsItsReceipts` (the reopen): a repeated operation id
/// answers its receipt without running again.
#[test]
fn reopening_a_window_keeps_its_receipts() {
    let mut live = origin(0);
    let window = live.fixture.window;
    let _other = live.fixture.core.library_mut().new_window(Some("other"));
    let target = wire(live.session);
    let rename = || args(|a| a.name = Some("renamed".into()));
    let first = operate(
        &mut live,
        Command::Session(SessionCmd::Rename),
        Some(&target),
        rename(),
        "op-once",
    );
    assert_eq!(outcome_of(&first).as_deref(), Some(outcome::APPLIED), "{first:?}");
    let close = live
        .fixture
        .send(Command::Window(WindowCmd::Close), Some(&wire(window)), Args::default());
    assert!(close.ok, "{close:?}");
    let _ = live.fixture.core.commit();
    let blank = live.fixture.core.library().blank_store();
    live.fixture.core.library_mut().open_window(window, blank);
    let again = operate(
        &mut live,
        Command::Session(SessionCmd::Rename),
        Some(&target),
        rename(),
        "op-once",
    );
    assert_eq!(receipt_of(&again), receipt_of(&first));
}

fn receipts_file(directory: &std::path::Path, window: Uuid) -> std::path::PathBuf {
    directory.join(format!("catalog-operations-{}.json", wire(window)))
}

/// Upstream keeps a window's receipts in its snapshot: a deleted window takes its receipts file with it and ends its
/// streams.
#[test]
fn deleting_a_window_removes_its_receipts_file() {
    let state = tempfile::tempdir().unwrap();
    let mut live = live_with(0, RestoreMode::Live);
    live.fixture
        .core
        .serve_origin_windows(HOST.to_owned(), Some(state.path()));
    run(&live, live.left);
    let window = live.fixture.window;
    let name = live.fixture.core.library().window_name(Some(window));
    let _other = live.fixture.core.library_mut().new_window(Some("other"));
    let streams = viewers(&mut live);
    let target = wire(live.session);
    let rename = operate(
        &mut live,
        Command::Session(SessionCmd::Rename),
        Some(&target),
        args(|a| a.name = Some("renamed".into())),
        "op-gone",
    );
    assert!(rename.ok, "{rename:?}");
    assert!(receipts_file(state.path(), window).exists());
    let delete = live
        .fixture
        .send(Command::Window(WindowCmd::Delete), Some(&wire(window)), Args::default());
    assert!(delete.ok, "{delete:?}");
    let _ = live.fixture.core.commit();
    assert!(!receipts_file(state.path(), window).exists());
    for stream in streams {
        assert_eq!(
            refusal(&stream),
            Some((format!("window {name} is closed on box"), false))
        );
    }
    assert!(live.fixture.core.save_waiting_operations());
    assert!(!receipts_file(state.path(), window).exists());
}

/// A save of the receipts that the disk still has to take does not bring the file of a deleted window back.
#[test]
fn deleting_a_window_removes_receipts_that_wait_for_the_disk() {
    run_alone(|| {
        let state = tempfile::tempdir().unwrap();
        let mut live = live_with(0, RestoreMode::Live);
        live.fixture
            .core
            .serve_origin_windows(HOST.to_owned(), Some(state.path()));
        let window = live.fixture.window;
        let _other = live.fixture.core.library_mut().new_window(Some("other"));
        let file = receipts_file(state.path(), window);
        let (release, held) = std::sync::mpsc::channel::<()>();
        let held = Mutex::new(held);
        writer::start_with(
            state.path(),
            Box::new(move |_| {
                let _ = held.lock().unwrap().recv();
                Ok(())
            }),
        );
        writer::save(&file, b"{}".to_vec()).unwrap();
        let delete = live
            .fixture
            .send(Command::Window(WindowCmd::Delete), Some(&wire(window)), Args::default());
        assert!(delete.ok, "{delete:?}");
        drop(release);
        writer::finish(std::time::Duration::from_secs(20));
        assert!(!file.exists());
    });
}

/// A closed window's table is never written, not even by the quit's write of the waiting tables.
#[test]
fn a_closed_windows_receipts_are_not_written() {
    let state = tempfile::tempdir().unwrap();
    let mut live = live_with(0, RestoreMode::Live);
    live.fixture
        .core
        .serve_origin_windows(HOST.to_owned(), Some(state.path()));
    run(&live, live.left);
    let window = live.fixture.window;
    let _other = live.fixture.core.library_mut().new_window(Some("other"));
    let target = wire(live.session);
    let _ = operate(
        &mut live,
        Command::Session(SessionCmd::Rename),
        Some(&target),
        args(|a| a.name = Some("renamed".into())),
        "op-closed",
    );
    std::fs::remove_file(receipts_file(state.path(), window)).unwrap();
    let close = live
        .fixture
        .send(Command::Window(WindowCmd::Close), Some(&wire(window)), Args::default());
    assert!(close.ok, "{close:?}");
    live.fixture.core.catalog.windows.get_mut(&window).unwrap().unsaved = true;
    assert!(live.fixture.core.save_waiting_operations());
    assert!(!receipts_file(state.path(), window).exists());
}

/// A deleted window's receipts file goes even when no viewer named the window in this run.
#[test]
fn deleting_a_window_no_viewer_named_removes_its_receipts_file() {
    let state = tempfile::tempdir().unwrap();
    let mut live = live_with(0, RestoreMode::Live);
    live.fixture
        .core
        .serve_origin_windows(HOST.to_owned(), Some(state.path()));
    let window = live.fixture.window;
    let _other = live.fixture.core.library_mut().new_window(Some("other"));
    std::fs::write(receipts_file(state.path(), window), "{}").unwrap();
    let delete = live
        .fixture
        .send(Command::Window(WindowCmd::Delete), Some(&wire(window)), Args::default());
    assert!(delete.ok, "{delete:?}");
    assert!(!receipts_file(state.path(), window).exists());
}

/// Upstream's `CatalogOperationBook.gone`: an operation whose window closes or goes while its read runs is answered
/// with the closed window, not from the table and not as a host without receipts.
#[test]
fn an_operation_whose_window_goes_during_its_read_is_answered_closed() {
    for delete in [false, true] {
        let mut live = origin(0);
        let window = live.fixture.window;
        let _other = live.fixture.core.library_mut().new_window(Some("other"));
        let posted = posting(&mut live);
        let target = wire(live.session);
        let mut request = operation(&live, Command::Session(SessionCmd::Rename), Some(&target), "op-gone");
        request.args.as_mut().unwrap().name = Some("renamed".into());
        let Dispatched::Pending { resume, .. } = live.fixture.core.begin(&request) else {
            panic!("the operation did not wait for its read")
        };
        let cmd = if delete { WindowCmd::Delete } else { WindowCmd::Close };
        let gone = live
            .fixture
            .send(Command::Window(cmd), Some(&wire(window)), Args::default());
        assert!(gone.ok, "{gone:?}");
        land(&mut live, &posted);
        let response = resume(&mut live.fixture.core).finish_now(&mut live.fixture.core);
        assert_eq!(
            response.error.as_deref(),
            Some("the catalog's window is closed"),
            "delete {delete}: {response:?}"
        );
        assert!(receipt_of(&response).is_none());
    }
}

/// The last pane of a listed row losing its live session rereads the panes on the next commit.
#[test]
fn a_listed_rows_lost_last_pane_is_held() {
    let mut live = origin(0);
    let stream = subscribed(&mut live);
    let _ = live.fixture.core.commit();
    assert!(entry(&stream.snapshot(), live.session).panes[0].held.is_none());
    let _ = ngterm_host::SessionHost::kill(&*live.host, &daemon_name(live.left), true);
    let _ = live.fixture.core.commit();
    assert!(entry(&stream.snapshot(), live.session).panes[0].held.is_none());
    let _ = live.fixture.core.pane_lost(live.session, &wire(live.left));
    let _ = live.fixture.core.commit();
    let snapshot = live
        .fixture
        .core
        .origin_source(live.fixture.window, Feed::Plain)
        .unwrap();
    assert_eq!(entry(&snapshot, live.session).panes[0].held, Some(true));
}

/// Upstream's `releaseOriginRestart`: the end of a restart and its follow rereads the panes, so a pane that stopped
/// meanwhile is held.
#[test]
fn the_end_of_a_restart_rereads_the_panes() {
    let mut live = origin(0);
    let _stream = subscribed(&mut live);
    let _ = live.fixture.core.commit();
    let daemon = daemon_name(live.left);
    live.host.set_record(&daemon, Some(1), Some(100), None);
    let request = Request {
        cmd: Command::Session(SessionCmd::Restart),
        target: Some(wire(live.session)),
        args: Some(args(|a| {
            (a.pane, a.command) = (Some("left".to_owned()), Some("cat".to_owned()));
        })),
    };
    let short = std::time::Duration::from_millis(50);
    live.fixture.core.live.restart_waits = crate::commands::restart_follow::RestartWaits {
        shell: short,
        follow: short,
        ..Default::default()
    };
    // no new shell shows up: the restart fails once it holds the pane, and so does its follow
    let restart = live.fixture.core.begin(&request).finish_now(&mut live.fixture.core);
    assert!(!restart.ok, "{restart:?}");
    while live.fixture.core.restart_follows_waiting() {
        live.fixture.core.remote_tick(std::time::Instant::now());
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let _ = ngterm_host::SessionHost::kill(&*live.host, &daemon, true);
    let _ = live.fixture.core.commit();
    let snapshot = live
        .fixture
        .core
        .origin_source(live.fixture.window, Feed::Plain)
        .unwrap();
    assert_eq!(entry(&snapshot, live.session).panes[0].held, Some(true));
}

/// Upstream's `originRereads`: a hello that arrives while a read runs waits for the read after it.
#[test]
fn a_hello_during_a_read_waits_for_the_reread() {
    let mut live = origin(0);
    let posted = posting(&mut live);
    let _ = live.fixture.core.request_origin_read();
    let stream = subscribed(&mut live);
    land(&mut live, &posted);
    assert!(stream.frames().is_empty(), "the read before the hello answered it");
    land(&mut live, &posted);
    assert!(entry(&stream.snapshot(), live.session).panes[0].held.is_none());
}

/// Upstream's `originConfirmations`: a pane a restart confirms while a read runs stays running when that read lands.
#[test]
fn a_pane_confirmed_during_a_read_stays_running() {
    let mut live = origin(0);
    let posted = posting(&mut live);
    let stream = subscribed(&mut live);
    land(&mut live, &posted);
    assert!(entry(&stream.snapshot(), live.session).panes[0].held.is_none());
    let daemon = daemon_name(live.left);
    let _ = ngterm_host::SessionHost::kill(&*live.host, &daemon, true);
    let _ = live.fixture.core.request_origin_read();
    live.fixture.core.publish_respawn(live.session, daemon);
    land(&mut live, &posted);
    let snapshot = live
        .fixture
        .core
        .origin_source(live.fixture.window, Feed::Plain)
        .unwrap();
    assert_eq!(entry(&snapshot, live.session).panes[0].held, None);
}
