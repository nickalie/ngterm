//! A row attached from another machine converts, duplicates and splits on its origin, and takes the panes the origin
//! adds after the attach (upstream's `ControlServerAttachedForwardTests.swift`): the origin's own `ngtermctl` runs once, the
//! session it created is listed there until it is attachable, and it attaches here beside the row.

use std::sync::Arc;
use std::time::{Duration, Instant};

use ngterm_host::fakes::FakeSurface;
use ngterm_proto::command::SessionCmd;
use ngterm_proto::{Command, Request, Response};
use serde_json::{Value, json};
use uuid::Uuid;

use super::attached_forward::{ORIGIN_SESSION, Script, attached, carries, printed, send, with_scratch};
use super::viewer::{Viewer, viewer_with};
use super::{failure, wire};
use crate::Core;
use crate::dispatch::Dispatched;
use crate::live::daemon_name;
use crate::remote::tree::RemoteCommandResult;
use crate::remote::viewer_run::readable;
use crate::sidebar_actions::SidebarAction;

const CREATED: &str = "0E2B7C1A-5D4F-4E3B-9A61-7C2D8F0B1A23";

/// The origin's listing with its session `created`, attachable.
fn listing(created: &str) -> RemoteCommandResult {
    printed(&json!({"ok": true, "result": {"remote": {
        "endpoint": {"executable": "/opt/ngterm/bin/ngterm-session", "socketDirectory": "/tmp/ngterm-live-o"},
        "presentation": 1,
        "sessions": [{
            "id": created, "name": "fresh", "windowID": "W", "windowName": "main", "workspaceID": "WS",
            "workspaceName": "dev", "cwd": "/repo",
            "panes": [{"pane": "left", "daemon": daemon_name(Uuid::new_v4())}]
        }]
    }}}))
}

fn ok(result: &Value) -> RemoteCommandResult {
    printed(&json!({"ok": true, "result": result}))
}

/// A one-pane row attached from `origin`, every later ssh call answered from `replies`.
pub(super) fn row(replies: Vec<RemoteCommandResult>) -> (Viewer, Arc<Script>) {
    attached(viewer_with(false), &["layout"], replies)
}

fn uuid(value: &Value) -> Uuid {
    Uuid::parse_str(value.as_str().unwrap()).unwrap()
}

fn origin_session_of(viewer: &Viewer, row: Uuid) -> String {
    let store = viewer.fixture.store();
    let state = store.session(row).unwrap().remote_presentation().unwrap();
    state.binding.remote_session_id.clone()
}

/// Starts `cmd` on the viewer's row and runs it until `stop` holds, handing back what is still pending.
fn start_until(viewer: &mut Viewer, cmd: Command, stop: impl Fn(&Core) -> bool) -> Dispatched {
    let request = Request {
        target: Some(wire(viewer.session)),
        ..Request::new(cmd)
    };
    let mut dispatched = viewer.fixture.core.begin(&request);
    let deadline = Instant::now() + Duration::from_secs(10);
    while !stop(&viewer.fixture.core) {
        assert!(Instant::now() < deadline, "the run never got there");
        dispatched = match dispatched {
            Dispatched::Pending { resume, .. } => resume(&mut viewer.fixture.core),
            done @ Dispatched::Done(_) => return done,
        };
    }
    dispatched
}

// MARK: - convert

#[test]
fn a_convert_makes_the_parent_on_the_origin_and_nests_the_row_under_it_here() {
    let replies = vec![ok(&json!({"id": ORIGIN_SESSION, "parent": CREATED})), listing(CREATED)];
    let (mut viewer, script) = row(replies);
    let slot = viewer.fixture.store().session_location(viewer.session).unwrap().index;

    let reply = send(&mut viewer, Command::Session(SessionCmd::CompanionConvert), |_| {});

    assert!(reply.ok, "{reply:?}");
    let lines = script.lines();
    assert!(
        carries(
            &lines[0],
            &["session", "convert", "--companion", "--target", ORIGIN_SESSION]
        ),
        "{lines:?}"
    );
    assert_eq!(lines.len(), 2, "the convert and one listing: {lines:?}");
    let result = reply.result.unwrap();
    assert_eq!(result["id"], json!(wire(viewer.session)));
    let parent = uuid(&result["parent"]);
    assert_eq!(origin_session_of(&viewer, parent), CREATED);
    let store = viewer.fixture.store();
    assert_eq!(store.session_location(parent).unwrap().index, slot);
    assert_eq!(viewer.session().parent_id(), Some(parent));
    assert_eq!(
        store.selected_session_id(),
        Some(viewer.session),
        "the row keeps the selection"
    );
}

#[test]
fn a_row_moved_under_another_while_its_converted_parent_attaches_stays_where_it_moved() {
    let replies = vec![ok(&json!({"id": ORIGIN_SESSION, "parent": CREATED})), listing(CREATED)];
    let (mut viewer, script) = row(replies);
    let destination = viewer.fixture.add_session(viewer.fixture.workspace);
    let pending = start_until(&mut viewer, Command::Session(SessionCmd::CompanionConvert), |_| {
        // the listing still has to answer after the origin's first line
        !script.lines().is_empty()
    });
    let id = viewer.session;
    viewer.fixture.store_mut().unwrap().nest(id, destination);

    let reply = pending.finish_now(&mut viewer.fixture.core);

    assert_eq!(
        reply,
        failure(
            "converted on origin and attached its new parent here, but the row moved under another session meanwhile \
             and stays there"
        )
    );
    assert_eq!(viewer.session().parent_id(), Some(destination));
}

#[test]
fn a_row_closed_before_its_converted_parent_attaches_is_reported_closed_not_moved() {
    let replies = vec![ok(&json!({"id": ORIGIN_SESSION, "parent": CREATED})), listing(CREATED)];
    let (mut viewer, script) = row(replies);
    let before = viewer.fixture.store().sessions().count();
    let pending = start_until(&mut viewer, Command::Session(SessionCmd::CompanionConvert), |_| {
        // the listing still has to answer after the origin's first line
        !script.lines().is_empty()
    });
    let id = viewer.session;
    viewer.fixture.store_mut().unwrap().close_session(id);

    let reply = pending.finish_now(&mut viewer.fixture.core);

    assert_eq!(
        reply,
        failure(&format!(
            "created session {CREATED} on origin but could not attach it: its row here was closed; `ngtermctl live \
             attach origin {CREATED}` attaches it"
        ))
    );
    assert_eq!(viewer.fixture.store().sessions().count(), before - 1);
}

#[test]
fn an_origin_that_does_not_name_what_it_created_is_reported_and_never_listed() {
    let (mut viewer, script) = row(vec![ok(&json!({"id": ORIGIN_SESSION}))]);
    let reply = send(&mut viewer, Command::Session(SessionCmd::CompanionConvert), |_| {});
    assert_eq!(reply, failure("origin did it but did not name the session it created"));
    assert_eq!(script.lines().len(), 1);
}

#[test]
fn a_convert_the_origin_refuses_changes_nothing_here() {
    let refused = printed(&json!({"ok": false, "error": "already a companion"}));
    let (mut viewer, script) = row(vec![refused]);
    let before = viewer.fixture.store().sessions().count();
    let reply = send(&mut viewer, Command::Session(SessionCmd::CompanionConvert), |_| {});
    assert_eq!(reply, failure("already a companion"));
    assert_eq!(viewer.fixture.store().sessions().count(), before);
    assert_eq!(viewer.session().parent_id(), None);
    assert_eq!(script.lines().len(), 1, "never retried");
}

// MARK: - duplicate

#[test]
fn a_duplicate_creates_the_session_in_the_origins_directory_and_attaches_it_after_the_row() {
    let (mut viewer, script) = row(vec![ok(&json!({"id": CREATED})), listing(CREATED)]);
    let slot = viewer.fixture.store().session_location(viewer.session).unwrap().index;

    let reply = send(&mut viewer, Command::Session(SessionCmd::Duplicate), |_| {});

    assert!(reply.ok, "{reply:?}");
    let lines = script.lines();
    assert!(
        carries(
            &lines[0],
            &[
                "session",
                "new",
                "--after",
                ORIGIN_SESSION,
                "--no-select",
                "--cwd=/repo"
            ]
        ),
        "no pane reported a directory, so the origin's listing names it: {lines:?}"
    );
    let copy = uuid(&reply.result.unwrap()["id"]);
    assert_eq!(origin_session_of(&viewer, copy), CREATED);
    let store = viewer.fixture.store();
    assert_eq!(store.session_location(copy).unwrap().index, slot + 1);
    assert_eq!(store.session(copy).unwrap().parent_id(), None);
    assert_eq!(store.selected_session_id(), Some(copy));
}

#[test]
fn a_duplicate_starts_in_the_directory_the_focused_pane_reported() {
    let (mut viewer, script) = row(vec![ok(&json!({"id": CREATED})), listing(CREATED)]);
    let id = viewer.session;
    let store = viewer.fixture.store_mut().unwrap();
    store.session_mut(id).unwrap().report_pwd(false, "/srv/app");

    let reply = send(&mut viewer, Command::Session(SessionCmd::Duplicate), |_| {});

    assert!(reply.ok, "{reply:?}");
    let lines = script.lines();
    assert!(
        carries(
            &lines[0],
            &[
                "session",
                "new",
                "--after",
                ORIGIN_SESSION,
                "--no-select",
                "--cwd=/srv/app"
            ]
        ),
        "{lines:?}"
    );
}

#[test]
fn a_duplicate_from_a_focused_split_with_no_reported_directory_starts_in_the_primary_panes() {
    let (mut viewer, script) = row(vec![ok(&json!({"id": CREATED})), listing(CREATED)]);
    let id = viewer.session;
    let store = viewer.fixture.store_mut().unwrap();
    let session = store.session_mut(id).unwrap();
    session.report_pwd(false, "/srv/app");
    session.split.exists = true;
    session.split.focused = true;
    session.split_surface.replace(Box::new(FakeSurface::new("R")));

    let reply = send(&mut viewer, Command::Session(SessionCmd::Duplicate), |_| {});

    assert!(reply.ok, "{reply:?}");
    let lines = script.lines();
    assert!(carries(&lines[0], &["--no-select", "--cwd=/srv/app"]), "{lines:?}");
}

fn duplicate_cwd_with_split(split_focused: bool) -> Vec<String> {
    let (mut viewer, script) = row(vec![ok(&json!({"id": CREATED})), listing(CREATED)]);
    let id = viewer.session;
    let store = viewer.fixture.store_mut().unwrap();
    let session = store.session_mut(id).unwrap();
    session.report_pwd(false, "/srv/app");
    session.report_pwd(true, "/srv/split");
    session.split.exists = true;
    session.split.focused = split_focused;
    session.split_surface.replace(Box::new(FakeSurface::new("R")));

    let reply = send(&mut viewer, Command::Session(SessionCmd::Duplicate), |_| {});

    assert!(reply.ok, "{reply:?}");
    script.lines()
}

#[test]
fn a_duplicate_from_a_focused_split_starts_in_the_directory_the_split_reported() {
    let lines = duplicate_cwd_with_split(true);
    assert!(carries(&lines[0], &["--no-select", "--cwd=/srv/split"]), "{lines:?}");
}

#[test]
fn a_duplicate_with_the_primary_focused_starts_in_the_primary_panes_directory() {
    let lines = duplicate_cwd_with_split(false);
    assert!(carries(&lines[0], &["--no-select", "--cwd=/srv/app"]), "{lines:?}");
}

#[test]
fn a_duplicate_with_no_answer_is_unknown_and_attaches_nothing() {
    let silent = RemoteCommandResult {
        status: 255,
        stdout: String::new(),
        stderr: "ssh: timeout".to_owned(),
    };
    let (mut viewer, script) = row(vec![silent]);
    let before = viewer.fixture.store().sessions().count();
    let reply = send(&mut viewer, Command::Session(SessionCmd::Duplicate), |_| {});
    assert_eq!(
        reply,
        failure("origin gave no answer (ssh: timeout); whether a session was created there is unknown")
    );
    assert_eq!(viewer.fixture.store().sessions().count(), before);
    assert_eq!(script.lines().len(), 1);
}

// MARK: - the GUI

/// Moves the GUI's forwards on until none waits.
pub(super) fn settle(viewer: &mut Viewer) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !viewer.fixture.core.remote.viewer.attached_forwards.is_empty() {
        assert!(Instant::now() < deadline, "the forward never finished");
        std::thread::sleep(Duration::from_millis(5));
        viewer.fixture.core.advance_attached_forwards(Instant::now());
    }
}

pub(super) fn hud_message(viewer: &Viewer) -> Option<String> {
    viewer.session().overlay.effective_hud_spec().map(|hud| hud.message)
}

/// [`row`] whose panels can paint: the GUI's panels are HUDs.
pub(super) fn gui_row(replies: Vec<RemoteCommandResult>) -> (Viewer, Arc<Script>, tempfile::TempDir) {
    let (mut viewer, script) = row(replies);
    let bodies = tempfile::tempdir().unwrap();
    viewer.fixture.core.set_hud_body_dir(bodies.path().to_path_buf());
    (viewer, script, bodies)
}

#[test]
fn a_gui_convert_of_an_attached_row_asks_the_origin_with_a_panel_over_the_row() {
    let replies = vec![ok(&json!({"id": ORIGIN_SESSION, "parent": CREATED})), listing(CREATED)];
    let (mut viewer, script, _bodies) = gui_row(replies);
    let window = viewer.fixture.window;
    let id = viewer.session;

    assert!(
        viewer
            .fixture
            .core
            .sidebar_action(window, SidebarAction::ConvertToCompanion(id))
    );
    assert!(
        hud_message(&viewer).is_some_and(|message| message.contains("asking origin…")),
        "{:?}",
        hud_message(&viewer)
    );
    settle(&mut viewer);

    let parent = viewer
        .session()
        .parent_id()
        .expect("nested under the origin's new parent");
    assert_eq!(origin_session_of(&viewer, parent), CREATED);
    assert!(carries(
        &script.lines()[0],
        &["session", "convert", "--companion", "--target", ORIGIN_SESSION]
    ));
    assert_eq!(hud_message(&viewer), None, "the panel closes");
}

#[test]
fn a_gui_convert_the_origin_refuses_shows_why_over_the_row() {
    let refused = printed(&json!({"ok": false, "error": "already a companion"}));
    let (mut viewer, _, _bodies) = gui_row(vec![refused]);
    let window = viewer.fixture.window;
    let id = viewer.session;
    assert!(
        viewer
            .fixture
            .core
            .sidebar_action(window, SidebarAction::ConvertToCompanion(id))
    );
    settle(&mut viewer);
    assert!(
        hud_message(&viewer).is_some_and(|message| message.contains("already a companion")),
        "{:?}",
        hud_message(&viewer)
    );
    assert_eq!(viewer.session().parent_id(), None);
}

// MARK: - panes the origin adds

fn layout(viewer: &mut Viewer, panes: &[Uuid], primary: Uuid, shown: bool) {
    let panes: Vec<String> = panes.iter().copied().map(wire).collect();
    viewer.frame(
        json!({"kind": "layout", "layout": {"panes": panes, "primary": wire(primary), "axis": "vertical",
        "shown": shown}}),
    );
}

#[test]
fn a_layout_adding_a_split_attaches_its_origin_daemon_here_without_the_lead() {
    let (mut viewer, _) = row(Vec::new());
    let (left, added) = viewer.origin;
    let focused = viewer.session().split.focused;

    layout(&mut viewer, &[left, added], left, true);

    let row = viewer.session();
    assert!(row.split.exists && row.split.shown);
    assert_eq!(row.split.axis, crate::model::SplitAxis::LeftRight);
    assert_eq!(row.split.focused, focused, "the origin's change moves no focus here");
    let pane = row.split_pane_identity.unwrap();
    assert_eq!(row.remote_presentation().unwrap().binding.local_pane(added), Some(pane));
    let command = readable(row.split_launch.command.as_deref().unwrap());
    assert!(
        command.contains(&daemon_name(added)) && command.contains("origin"),
        "{command}"
    );
    assert!(row.split_launch.wait);
    assert!(
        !command.contains("NGTERM_LIVE_MANAGED_CLAIM=1") && command.contains(":lost"),
        "{command}"
    );
}

#[test]
fn a_hidden_split_the_origin_adds_attaches_hidden() {
    let (mut viewer, _) = row(Vec::new());
    let (left, added) = viewer.origin;
    layout(&mut viewer, &[left, added], left, false);
    let row = viewer.session();
    assert!(row.split.exists && !row.split.shown);
}

#[test]
fn a_split_closed_here_is_never_added_again_by_a_layout() {
    let (mut viewer, _) = row(Vec::new());
    let (left, added) = viewer.origin;
    layout(&mut viewer, &[left, added], left, true);
    let id = viewer.session;
    viewer.fixture.store_mut().unwrap().close_split(id);

    layout(&mut viewer, &[left, added], left, true);

    assert!(!viewer.session().split.exists);
}

#[test]
fn a_pane_the_origin_made_primary_takes_the_primary_slot_once_its_terminal_is_up() {
    let (mut viewer, _) = row(Vec::new());
    let (left, added) = viewer.origin;
    layout(&mut viewer, &[left, added], left, true);
    let (primary, pane) = (
        viewer.session().pane_identity,
        viewer.session().split_pane_identity.unwrap(),
    );

    layout(&mut viewer, &[left, added], added, true);
    assert_eq!(
        viewer.session().pane_identity,
        primary,
        "an unrealized split waits for its terminal"
    );
    let id = viewer.session;
    let row = viewer.fixture.store_mut().unwrap().session_mut(id).unwrap();
    row.split_surface.replace(Box::new(FakeSurface::new(wire(pane))));
    viewer.fixture.core.remote_tick(Instant::now());

    let row = viewer.session();
    assert_eq!(row.pane_identity, pane, "the added pane moved to the primary slot");
    let binding = &row.remote_presentation().unwrap().binding;
    assert_eq!(binding.local_pane(added), Some(row.pane_identity));
    assert_eq!(binding.local_pane(left), row.split_pane_identity);
}

#[test]
fn a_replacement_split_attaches_once_the_removed_one_closes_here() {
    let (mut viewer, _) = attached(viewer_with(true), &["layout"], Vec::new());
    let (left, right) = viewer.origin;
    let old = viewer.session().split_pane_identity.unwrap();
    let replacement = Uuid::new_v4();

    layout(&mut viewer, &[left, replacement], left, true);

    let row = viewer.session();
    let pane = row.split_pane_identity.expect("the replacement took the freed slot");
    assert_ne!(pane, old);
    let binding = &row.remote_presentation().unwrap().binding;
    assert_eq!(binding.local_pane(replacement), Some(pane));
    assert_eq!(binding.local_pane(right), Some(old), "the closed replica stays mapped");
}

#[test]
fn the_dispatcher_answers_a_refused_convert_target_in_its_own_words() {
    let (mut viewer, script) = row(Vec::new());
    let response: Response = viewer.fixture.send(
        Command::Session(SessionCmd::CompanionConvert),
        Some("no-such-row"),
        super::args(|_| {}),
    );
    assert_eq!(response, failure("no such session: no-such-row"));
    assert!(script.lines().is_empty());
}

// MARK: - split

#[test]
fn a_split_runs_on_the_origin_and_changes_nothing_here_until_its_layout_comes() {
    let (mut viewer, script) = row(vec![ok(&json!({"id": ORIGIN_SESSION}))]);
    let reply = send(&mut viewer, Command::Session(SessionCmd::Split), |args| {
        args.mode = Some("on".to_owned());
        args.axis = Some("horizontal".to_owned());
    });
    assert!(reply.ok, "{reply:?}");
    let lines = script.lines();
    assert_eq!(lines.len(), 1);
    assert!(
        carries(
            &lines[0],
            &[
                "session",
                "split",
                "visibility",
                "on",
                "--target",
                ORIGIN_SESSION,
                "--axis",
                "horizontal"
            ]
        ),
        "{}",
        lines[0]
    );
    assert!(!viewer.session().split.exists, "the origin's layout adds the pane");
    assert!(
        !lines[0].contains("--attach-pending"),
        "a split starts a plain shell: {}",
        lines[0]
    );
}

/// A duplicate starts a fresh shell and a hidden split starts nothing, so neither asks the origin to hold a program.
#[test]
fn a_plain_duplicate_and_a_hidden_split_ask_the_origin_no_hold() {
    let (mut viewer, script) = row(vec![ok(&json!({"id": CREATED})), listing(CREATED), ok(&json!({}))]);
    let duplicate = send(&mut viewer, Command::Session(SessionCmd::Duplicate), |_| {});
    assert!(duplicate.ok, "{duplicate:?}");
    let hide = send(&mut viewer, Command::Session(SessionCmd::Split), |args| {
        args.mode = Some("off".to_owned());
    });
    assert!(hide.ok, "{hide:?}");
    let lines = script.lines();
    assert!(carries(&lines[0], &["session", "new", "--after"]), "{lines:?}");
    assert!(
        carries(&lines[2], &["session", "split", "visibility", "off"]),
        "{lines:?}"
    );
    assert!(lines.iter().all(|line| !line.contains("--attach-pending")), "{lines:?}");
}

#[test]
fn a_split_close_runs_on_the_origin_and_leaves_the_pane_to_its_layout() {
    let (mut viewer, script) = attached(viewer_with(true), &["layout"], vec![ok(&json!({"id": ORIGIN_SESSION}))]);
    let reply = send(&mut viewer, Command::Session(SessionCmd::SplitClose), |_| {});
    assert!(reply.ok, "{reply:?}");
    let lines = script.lines();
    assert_eq!(lines.len(), 1);
    assert!(
        carries(&lines[0], &["session", "split", "close", "--target", ORIGIN_SESSION]),
        "{}",
        lines[0]
    );
    assert!(viewer.session().split.exists, "the origin's layout removes the pane");
}

#[test]
fn an_invalid_split_axis_is_refused_here_and_never_reaches_the_origin() {
    let (mut viewer, script) = row(Vec::new());
    let reply = send(&mut viewer, Command::Session(SessionCmd::Split), |args| {
        args.axis = Some("diagonal".to_owned());
    });
    assert_eq!(reply, failure("invalid split axis: diagonal (vertical|horizontal)"));
    assert!(script.lines().is_empty());
}

fn select_row(viewer: &mut Viewer) {
    let id = viewer.session;
    viewer.fixture.store_mut().unwrap().select_session(Some(id));
}

#[test]
fn the_toggle_split_action_shows_a_hidden_split_on_the_origin_in_its_axis() {
    let (mut viewer, script, _bodies) = gui_row(vec![ok(&json!({"id": ORIGIN_SESSION}))]);
    select_row(&mut viewer);
    let at = crate::app_actions::ActionOrigin {
        window: viewer.fixture.window,
        quick: false,
    };
    viewer
        .fixture
        .core
        .perform_builtin(at, crate::keymap::BuiltinAction::ToggleHorizontalSplit);
    settle(&mut viewer);
    let lines = script.lines();
    assert_eq!(lines.len(), 1);
    assert!(
        carries(
            &lines[0],
            &[
                "session",
                "split",
                "visibility",
                "on",
                "--target",
                ORIGIN_SESSION,
                "--axis",
                "horizontal"
            ]
        ),
        "{}",
        lines[0]
    );
    assert!(!viewer.session().split.exists);
}

#[test]
fn the_toggle_split_action_hides_a_split_shown_in_its_axis_on_the_origin() {
    let (mut viewer, script) = attached(viewer_with(true), &["layout"], vec![ok(&json!({"id": ORIGIN_SESSION}))]);
    let bodies = tempfile::tempdir().unwrap();
    viewer.fixture.core.set_hud_body_dir(bodies.path().to_path_buf());
    select_row(&mut viewer);
    let at = crate::app_actions::ActionOrigin {
        window: viewer.fixture.window,
        quick: false,
    };
    let axis = viewer.session().split.axis;
    let action = if axis == crate::model::SplitAxis::TopBottom {
        crate::keymap::BuiltinAction::ToggleHorizontalSplit
    } else {
        crate::keymap::BuiltinAction::ToggleSplit
    };
    viewer.fixture.core.perform_builtin(at, action);
    settle(&mut viewer);
    let lines = script.lines();
    assert_eq!(lines.len(), 1);
    assert!(
        carries(
            &lines[0],
            &[
                "session",
                "split",
                "visibility",
                "off",
                "--target",
                ORIGIN_SESSION,
                "--axis",
                axis.wire_name()
            ]
        ),
        "{}",
        lines[0]
    );
    assert!(viewer.session().split.shown, "the origin's layout hides it");
}

#[test]
fn the_close_split_menu_command_closes_the_split_on_the_origin() {
    let (mut viewer, script) = attached(viewer_with(true), &["layout"], vec![ok(&json!({"id": ORIGIN_SESSION}))]);
    let bodies = tempfile::tempdir().unwrap();
    viewer.fixture.core.set_hud_body_dir(bodies.path().to_path_buf());
    select_row(&mut viewer);
    let window = viewer.fixture.window;
    viewer
        .fixture
        .core
        .perform_menu_command(window, crate::palette_catalog::PaletteCommand::CloseSplit);
    settle(&mut viewer);
    let lines = script.lines();
    assert_eq!(lines.len(), 1);
    assert!(
        carries(&lines[0], &["session", "split", "close", "--target", ORIGIN_SESSION]),
        "{}",
        lines[0]
    );
}

#[test]
fn a_gui_split_the_origin_refuses_shows_why_over_the_row() {
    let refused = printed(&json!({"ok": false, "error": "session has ended"}));
    let (mut viewer, _, _bodies) = gui_row(vec![refused]);
    select_row(&mut viewer);
    let at = crate::app_actions::ActionOrigin {
        window: viewer.fixture.window,
        quick: false,
    };
    viewer
        .fixture
        .core
        .perform_builtin(at, crate::keymap::BuiltinAction::ToggleSplit);
    settle(&mut viewer);
    assert!(
        hud_message(&viewer).is_some_and(|message| message.contains("session has ended")),
        "{:?}",
        hud_message(&viewer)
    );
    assert!(!viewer.session().split.exists);
}

#[test]
fn a_gui_scratch_the_origin_refuses_names_the_action_as_upstream_does() {
    let (mut viewer, script) = with_scratch(None, Some(false));
    let bodies = tempfile::tempdir().unwrap();
    viewer.fixture.core.set_hud_body_dir(bodies.path().to_path_buf());
    script
        .replies
        .lock()
        .unwrap()
        .push_back(printed(&json!({"ok": false, "error": "session has ended"})));
    select_row(&mut viewer);
    let at = crate::app_actions::ActionOrigin {
        window: viewer.fixture.window,
        quick: false,
    };
    viewer
        .fixture
        .core
        .perform_builtin(at, crate::keymap::BuiltinAction::ToggleScratch);
    settle(&mut viewer);
    let message = hud_message(&viewer).unwrap_or_default();
    assert!(message.starts_with("Scratch: "), "{message:?}");
    assert!(message.contains("session has ended"), "{message:?}");
}

#[test]
fn a_remote_pane_with_nothing_to_attach_gets_an_error_receipt_and_never_a_local_shell() {
    let (mut viewer, script) = row(Vec::new());
    let id = viewer.session;
    viewer.fixture.store_mut().unwrap().set_split_visibility(id, true, None);
    let pane = viewer.session().split_pane_identity.unwrap();
    assert!(viewer.session().split_launch.command.is_none());
    let row = viewer.fixture.store_mut().unwrap().session_mut(id).unwrap();
    row.split_surface.replace(Box::new(FakeSurface::new(wire(pane))));

    assert_eq!(viewer.fixture.core.request_pane_spawn(id, &wire(pane)), None);

    let grants = viewer.fixture.core.take_spawn_grants();
    let seed = &grants.iter().find(|grant| grant.token == wire(pane)).unwrap().seed;
    let command = seed.command.as_deref().unwrap();
    if cfg!(windows) {
        assert_eq!(
            command,
            "echo Could not open remote pane. See notification for details. & exit /b 1"
        );
    } else {
        assert!(
            command.contains("Could not open the remote pane") && command.contains("exit 1"),
            "{command}"
        );
    }
    assert!(seed.wait_after_command && seed.remote);
    assert!(script.lines().is_empty(), "nothing is asked of the origin");
}

#[test]
fn closing_a_split_swapped_here_swaps_the_origin_first_so_the_pane_shown_on_the_left_stays() {
    let replies = vec![ok(&json!({"id": ORIGIN_SESSION})), ok(&json!({"id": ORIGIN_SESSION}))];
    let (mut viewer, script) = attached(viewer_with(true), &["layout"], replies);
    let (left, right) = viewer.origin;
    layout(&mut viewer, &[left, right], left, true);
    let id = viewer.session;
    viewer.fixture.core.swap_panes_here(id).unwrap();

    let reply = send(&mut viewer, Command::Session(SessionCmd::SplitClose), |_| {});

    assert!(reply.ok, "{reply:?}");
    let lines = script.lines();
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(
        carries(&lines[0], &["session", "swap", "--target", ORIGIN_SESSION]),
        "{}",
        lines[0]
    );
    assert!(
        carries(&lines[1], &["session", "split", "close", "--target", ORIGIN_SESSION]),
        "{}",
        lines[1]
    );
}

#[test]
fn a_swap_the_origin_refuses_closes_nothing_there() {
    let refused = printed(&json!({"ok": false, "error": "session has no split"}));
    let (mut viewer, script) = attached(viewer_with(true), &["layout"], vec![refused]);
    let (left, right) = viewer.origin;
    layout(&mut viewer, &[left, right], left, true);
    let id = viewer.session;
    viewer.fixture.core.swap_panes_here(id).unwrap();

    let reply = send(&mut viewer, Command::Session(SessionCmd::SplitClose), |_| {});

    assert_eq!(reply, failure("session has no split"));
    assert_eq!(script.lines().len(), 1, "no close after a refused swap");
}
