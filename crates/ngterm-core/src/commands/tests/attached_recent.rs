//! Recent Closed and undo for rows attached from another machine (upstream's `ControlServerAttachedRecentTests.swift`):
//! a closed attached row is a `remote` entry, reopening it attaches the session again or has the origin reopen its own
//! entry first, the entry stays until the session is shown here, and an undoable terminate is undone on its origin.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ngterm_proto::command::{RecentCmd, SessionCmd};
use ngterm_proto::{Command, Response};
use serde_json::{Value, json};
use uuid::Uuid;

use super::viewer::{Viewer, viewer_with};
use super::{args, wire};
use crate::app_actions::ActionOrigin;
use crate::commands::notify::NotificationEffect;
use crate::dispatch::Dispatched;
use crate::keymap::BuiltinAction;
use crate::live::daemon_name;
use crate::menu_lists::MenuListAction;
use crate::model::Session;
use crate::palette_catalog::PaletteFacts;
use crate::remote::attached::AttachedOrigin;
use crate::remote::attached_recent::{AttachedUndo, NOT_IN_REMOTE_WINDOW, undo_origin_close};
use crate::remote::tree::{RemoteCommandResult, RemoteCommandRunner};
use crate::sidebar_actions::SidebarAction;

const ORIGIN_SESSION: &str = "0A0B0C0D-0000-0000-0000-00000000000A";

/// Answers each ssh call with the next scripted reply, recording the remote command line.
#[derive(Default)]
struct Script {
    replies: Mutex<VecDeque<RemoteCommandResult>>,
    lines: Mutex<Vec<String>>,
}

impl RemoteCommandRunner for Script {
    fn run(&self, argv: &[String], _deadline: Duration) -> RemoteCommandResult {
        self.lines
            .lock()
            .unwrap()
            .push(argv.last().cloned().unwrap_or_default());
        self.replies.lock().unwrap().pop_front().unwrap_or(RemoteCommandResult {
            status: 255,
            stdout: String::new(),
            stderr: "no route to host".to_owned(),
        })
    }
}

impl Script {
    fn lines(&self) -> Vec<String> {
        self.lines.lock().unwrap().clone()
    }

    fn push(&self, reply: RemoteCommandResult) {
        self.replies.lock().unwrap().push_back(reply);
    }
}

fn printed(body: &Value) -> RemoteCommandResult {
    RemoteCommandResult {
        status: 0,
        stdout: body.to_string(),
        stderr: String::new(),
    }
}

fn ok(result: &Value) -> RemoteCommandResult {
    printed(&json!({"ok": true, "result": result}))
}

/// The origin's listing of `sessions`, each a terminal with one pane.
fn tree(sessions: &[&str]) -> RemoteCommandResult {
    let sessions: Vec<Value> = sessions
        .iter()
        .map(|id| {
            json!({"id": id, "name": "build", "windowID": "W", "windowName": "main", "workspaceID": "WS",
                "workspaceName": "dev", "cwd": "/repo",
                "panes": [{"pane": "left", "daemon": daemon_name(Uuid::new_v4())}]})
        })
        .collect();
    ok(&json!({"remote": {
        "endpoint": {"executable": "/opt/ngterm/bin/ngterm-session", "socketDirectory": "/tmp/ngterm-live-o"},
        "presentation": 1,
        "sessions": sessions
    }}))
}

fn reopened(entry: &str) -> RemoteCommandResult {
    ok(&json!({"recentOpen": {
        "item": {"id": entry, "kind": "session", "title": "build", "closedAt": 1.0, "workspaceID": "WS",
            "sessionIDs": [ORIGIN_SESSION]},
        "window": "W", "complete": true
    }}))
}

/// An attached row, terminated on its origin with `result` as the origin's answer; later ssh calls get `replies`.
fn terminated(result: &Value, undoable: bool, replies: Vec<RemoteCommandResult>) -> (Viewer, Arc<Script>) {
    let mut viewer = viewer_with(false);
    viewer.connect_listing(&["layout"], &json!({}));
    let script = Arc::new(Script::default());
    script.push(ok(result));
    for reply in replies {
        script.push(reply);
    }
    viewer.fixture.core.set_remote_runner(script.clone());
    let row = wire(viewer.session);
    let response = viewer.fixture.send(
        Command::Session(SessionCmd::Terminate),
        Some(&row),
        args(|a| a.undoable = undoable.then_some(true)),
    );
    assert!(response.ok, "{response:?}");
    viewer.fixture.core.commit();
    (viewer, script)
}

fn closed() -> Value {
    json!({"closed": [ORIGIN_SESSION]})
}

fn entries(viewer: &Viewer) -> Vec<Uuid> {
    viewer
        .fixture
        .core
        .library()
        .remote_recent_closed_items()
        .iter()
        .map(|item| item.id)
        .collect()
}

fn entry(viewer: &Viewer) -> Uuid {
    *entries(viewer).first().expect("a remote entry")
}

fn reopen(viewer: &mut Viewer, target: Option<&str>, window: Option<&str>) -> Response {
    viewer.fixture.send(
        Command::Recent(RecentCmd::Open),
        target,
        args(|a| a.window = window.map(str::to_owned)),
    )
}

fn shown(viewer: &Viewer) -> Option<&Session> {
    viewer
        .fixture
        .store()
        .sessions()
        .find(|row| AttachedOrigin::of(row).is_some_and(|origin| origin.session == ORIGIN_SESSION))
}

/// Whether `line` carries `words` in order as the origin's CLI reads them, each quoted for its `/bin/sh -c` line.
fn carries(line: &str, words: &[&str]) -> bool {
    let quoted: Vec<String> = words.iter().map(|word| format!("'\\''{word}'\\''")).collect();
    line.contains(&quoted.join(" "))
}

#[test]
fn a_closed_attached_row_is_a_remote_entry_in_recent_list() {
    let (mut viewer, _) = terminated(&closed(), false, Vec::new());
    let id = entry(&viewer);
    let response = viewer
        .fixture
        .send(Command::Recent(RecentCmd::List), None, args(|_| {}));
    let recent = response.result.unwrap()["recent"].clone();
    let listed = recent
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["id"] == json!(wire(id)))
        .cloned()
        .expect("the remote entry");
    assert_eq!(listed["kind"], json!("remote"));
    assert_eq!(listed["host"], json!("origin"));
    assert_eq!(listed["subtitle"], json!("origin"));
    assert_eq!(listed["title"], json!("build"));
    assert_eq!(listed["sessionIDs"], json!([ORIGIN_SESSION]));
}

#[test]
fn an_entry_whose_session_the_origin_still_lists_attaches_back_in_its_place() {
    let (mut viewer, script) = terminated(&closed(), false, Vec::new());
    let workspace = viewer.fixture.workspace;
    let before = viewer.fixture.order(workspace);
    let after = viewer.fixture.add_session(workspace);
    let id = entry(&viewer);
    script.push(tree(&[ORIGIN_SESSION]));

    let response = reopen(&mut viewer, Some(&wire(id)), None);

    assert!(response.ok, "{response:?}");
    let result = response.result.unwrap();
    let row = shown(&viewer).expect("the row attached again").id();
    assert_eq!(result["id"], json!(wire(row)));
    assert_eq!(result["recentOpen"]["item"]["kind"], json!("remote"));
    assert_eq!(result["recentOpen"]["complete"], json!(true));
    let mut expected = before;
    expected.push(row);
    expected.push(after);
    assert_eq!(viewer.fixture.order(workspace), expected);
    assert!(entries(&viewer).is_empty());
    assert!(!viewer.fixture.store().can_navigate_history(false), "a control reopen");
}

#[test]
fn a_top_level_entry_reopened_in_another_window_lands_among_its_top_level_sessions() {
    let mut viewer = viewer_with(false);
    viewer.connect_listing(&["layout"], &json!({}));
    let row = viewer.session;
    let store = viewer.fixture.store_mut().unwrap();
    store.ensure_root();
    let root = store.root_workspace_id().unwrap();
    assert!(store.move_session(row, root, None));
    let script = Arc::new(Script::default());
    script.push(ok(&closed()));
    viewer.fixture.core.set_remote_runner(script.clone());
    let response = viewer
        .fixture
        .send(Command::Session(SessionCmd::Terminate), Some(&wire(row)), args(|_| {}));
    assert!(response.ok, "{response:?}");
    viewer.fixture.core.commit();
    let id = entry(&viewer);
    let library = viewer.fixture.core.library_mut();
    let other = library.new_window(None);
    let other_store = library.store_mut(other).unwrap();
    other_store.ensure_root();
    let other_root = other_store.root_workspace_id().unwrap();
    let named = other_store.current_workspace_id().unwrap();
    assert_ne!(named, other_root);
    script.push(tree(&[ORIGIN_SESSION]));

    let response = reopen(&mut viewer, Some(&wire(id)), Some(&wire(other)));

    assert!(response.ok, "{response:?}");
    let reattached: Uuid = response.result.unwrap()["id"].as_str().unwrap().parse().unwrap();
    let other_store = viewer.fixture.core.library().store(other).unwrap();
    assert_eq!(
        other_store
            .workspace_for_session(reattached)
            .map(crate::model::Workspace::id),
        Some(other_root)
    );
    assert!(entries(&viewer).is_empty());
}

#[test]
fn a_gone_session_is_reopened_on_its_origin_through_the_recorded_entry() {
    let result = json!({"closed": [ORIGIN_SESSION], "recentID": "r1"});
    let replies = vec![tree(&[]), reopened("r1"), tree(&[ORIGIN_SESSION])];
    let (mut viewer, script) = terminated(&result, false, replies);
    let item = viewer.fixture.core.library().remote_recent_closed_items()[0].clone();
    assert_eq!(item.origin_recent_id.as_deref(), Some("r1"));

    let response = reopen(&mut viewer, Some(&wire(item.id)), None);

    assert!(response.ok, "{response:?}");
    let lines = script.lines();
    assert!(carries(&lines[2], &["recent", "open"]), "{lines:?}");
    assert!(lines[2].contains("r1"), "{lines:?}");
    assert!(shown(&viewer).is_some());
    assert!(entries(&viewer).is_empty());
}

#[test]
fn a_gone_session_with_no_recorded_entry_is_found_in_the_origins_list() {
    let theirs = json!({"recent": [
        {"id": "r8", "kind": "remote", "title": "other", "closedAt": 2.0, "workspaceID": "WS",
            "sessionIDs": [ORIGIN_SESSION], "host": "elsewhere"},
        {"id": "r9", "kind": "session", "title": "build", "closedAt": 1.0, "workspaceID": "WS",
            "sessionIDs": [ORIGIN_SESSION]}
    ]});
    let replies = vec![tree(&[]), ok(&theirs), reopened("r9"), tree(&[ORIGIN_SESSION])];
    let (mut viewer, script) = terminated(&closed(), false, replies);

    let response = reopen(&mut viewer, None, None);

    assert!(response.ok, "{response:?}");
    let lines = script.lines();
    assert!(carries(&lines[2], &["recent", "list"]), "{lines:?}");
    assert!(lines[3].contains("r9"), "{lines:?}");
    assert!(shown(&viewer).is_some());
}

#[test]
fn a_gone_session_the_origin_keeps_no_record_of_is_refused_and_keeps_the_entry() {
    let replies = vec![tree(&[]), ok(&json!({"recent": []}))];
    let (mut viewer, _) = terminated(&closed(), false, replies);
    let id = entry(&viewer);

    let response = reopen(&mut viewer, Some(&wire(id)), None);

    assert_eq!(
        response.error.as_deref(),
        Some("the session on origin is gone and origin keeps no record of it")
    );
    assert_eq!(entries(&viewer), vec![id]);
    assert!(shown(&viewer).is_none());
}

#[test]
fn an_origin_that_reopens_but_never_lists_the_session_keeps_the_entry_and_stops_at_the_budget() {
    let result = json!({"closed": [ORIGIN_SESSION], "recentID": "r1"});
    let mut replies = vec![tree(&[]), reopened("r1")];
    replies.extend((0..40).map(|_| tree(&[])));
    let (mut viewer, script) = terminated(&result, false, replies);
    let id = entry(&viewer);
    let start = Instant::now();
    let reads = Arc::clone(&script);
    // each listing and the wait after it take 1.5 s
    viewer.fixture.core.remote.clock = Box::new(move || {
        let listed = u32::try_from(reads.lines().len()).unwrap();
        start + Duration::from_millis(1500) * listed
    });

    let response = reopen(&mut viewer, Some(&wire(id)), None);

    assert_eq!(
        response.error.as_deref(),
        Some("origin reopened build but does not list it as attachable yet; Reopen tries again")
    );
    assert_eq!(entries(&viewer), vec![id]);
    let listings = script.lines().len() - 3;
    let budget = crate::remote::attached_recent::ORIGIN_REOPEN_BUDGET;
    assert!(
        Duration::from_millis(1500) * u32::try_from(listings).unwrap() <= budget + Duration::from_secs(2),
        "{listings} listings"
    );
}

#[test]
fn a_listing_that_comes_back_just_before_the_budget_ends_still_lists_once_more() {
    let result = json!({"closed": [ORIGIN_SESSION], "recentID": "r1"});
    let replies = vec![tree(&[]), reopened("r1"), tree(&[]), tree(&[ORIGIN_SESSION])];
    let (mut viewer, script) = terminated(&result, false, replies);
    let id = entry(&viewer);
    let start = Instant::now();
    let reads = Arc::clone(&script);
    let budget = crate::remote::attached_recent::ORIGIN_REOPEN_BUDGET;
    // the first listing comes back 300 ms before the budget ends, the next one after it
    viewer.fixture.core.remote.clock = Box::new(move || match reads.lines().len() {
        0..=3 => start,
        4 => start + budget.saturating_sub(Duration::from_millis(300)),
        _ => start + budget + Duration::from_millis(200),
    });

    let response = reopen(&mut viewer, Some(&wire(id)), None);

    assert!(response.ok, "{response:?}");
    assert!(shown(&viewer).is_some());
    assert!(entries(&viewer).is_empty());
}

#[test]
fn an_unreachable_origin_keeps_the_entry_and_adds_no_row() {
    let (mut viewer, _) = terminated(&closed(), false, Vec::new());
    let id = entry(&viewer);
    let rows = viewer.fixture.store().sessions().count();

    let response = reopen(&mut viewer, Some(&wire(id)), None);

    assert!(!response.ok);
    assert_eq!(entries(&viewer), vec![id]);
    assert_eq!(viewer.fixture.store().sessions().count(), rows);
}

#[test]
fn an_unknown_window_is_refused_before_the_origin_is_asked() {
    let (mut viewer, script) = terminated(&closed(), false, Vec::new());
    let id = entry(&viewer);

    let response = reopen(&mut viewer, Some(&wire(id)), Some("no-such-window"));

    assert!(!response.ok);
    assert_eq!(script.lines().len(), 1);
    assert_eq!(entries(&viewer), vec![id]);
}

#[test]
fn the_menus_reopen_with_a_server_window_frontmost_is_refused_before_the_origin_is_asked() {
    let (mut viewer, script) = terminated(&closed(), false, Vec::new());
    let id = entry(&viewer);
    let local = viewer.fixture.window;
    let (remote, _) = viewer.fixture.core.library_mut().new_remote_window("box");
    viewer.fixture.core.library_mut().frontmost_window_id = Some(remote);

    viewer.fixture.core.open_attached_recent(local, id);

    assert_eq!(script.lines().len(), 1);
    assert_eq!(entries(&viewer), vec![id]);
    let banners: Vec<String> = viewer
        .fixture
        .core
        .take_notifications()
        .into_iter()
        .filter_map(|effect| match effect {
            NotificationEffect::App { title, body, .. } => Some(format!("{title}|{body}")),
            _ => None,
        })
        .collect();
    assert_eq!(
        banners,
        [format!(
            "Command failed|Reopen Last Closed Item ({NOT_IN_REMOTE_WINDOW})"
        )]
    );
}

#[test]
fn a_local_entry_newer_than_the_remote_one_is_left_to_the_local_reopen() {
    let (mut viewer, script) = terminated(&closed(), false, Vec::new());
    let workspace = viewer.fixture.workspace;
    let local = viewer.fixture.add_session(workspace);
    viewer.fixture.store_mut().unwrap().close_session(local);
    viewer.fixture.core.commit();

    let response = reopen(&mut viewer, None, None);

    assert!(response.ok, "{response:?}");
    assert!(viewer.fixture.store().session(local).is_some());
    assert_eq!(script.lines().len(), 1);
    assert_eq!(entries(&viewer).len(), 1);
}

#[test]
fn recent_clear_empties_the_remote_entries_too() {
    let (mut viewer, _) = terminated(&closed(), false, Vec::new());
    let response = viewer
        .fixture
        .send(Command::Recent(RecentCmd::Clear), None, args(|_| {}));
    assert!(response.ok, "{response:?}");
    assert!(entries(&viewer).is_empty());
}

// MARK: - undo

fn undo_result() -> Value {
    json!({"undoable": true, "closed": [ORIGIN_SESSION], "undoID": "u1"})
}

#[test]
fn an_undoable_terminate_is_undone_on_its_origin_and_its_row_attached_again_in_its_window() {
    let (mut viewer, script) = terminated(
        &undo_result(),
        true,
        vec![ok(&json!({"id": "u1"})), tree(&[ORIGIN_SESSION])],
    );
    let window = viewer.fixture.window;
    let undo = viewer
        .fixture
        .core
        .attached_undos(window)
        .pop()
        .expect("an attached undo");
    assert_eq!(undo.undo_id, "u1");
    assert_eq!(undo.sessions, vec![ORIGIN_SESSION.to_owned()]);
    assert!(viewer.fixture.core.undo_origin_close_if_newer(window));

    let mut ticks = 0;
    while shown(&viewer).is_none() && ticks < 400 {
        viewer.fixture.core.remote_tick(Instant::now());
        std::thread::sleep(Duration::from_millis(5));
        ticks += 1;
    }

    assert!(shown(&viewer).is_some());
    let lines = script.lines();
    assert!(carries(&lines[1], &["session", "undo", "--target", "u1"]), "{lines:?}");
    assert!(viewer.fixture.core.attached_undos(window).is_empty());
    assert!(entries(&viewer).is_empty());
}

#[test]
fn an_origin_past_its_grace_refuses_the_undo_and_the_entry_stays() {
    let refusal = printed(&json!({"ok": false, "error": "the close is no longer undoable"}));
    let (mut viewer, _) = terminated(&undo_result(), true, vec![refusal]);
    let window = viewer.fixture.window;
    let undo = viewer.fixture.core.attached_undos(window).pop().unwrap();

    let response = undo_origin_close(&mut viewer.fixture.core, undo, window, None).finish_now(&mut viewer.fixture.core);

    assert_eq!(response.error.as_deref(), Some("the close is no longer undoable"));
    assert_eq!(entries(&viewer).len(), 1);
}

#[test]
fn undo_in_another_window_leaves_this_windows_origin_undo_alone() {
    let (mut viewer, script) = terminated(&undo_result(), true, Vec::new());
    let window = viewer.fixture.window;
    let other = viewer.fixture.core.library_mut().new_window(None);

    assert!(!viewer.fixture.core.undo_origin_close_if_newer(other));

    assert_eq!(viewer.fixture.core.attached_undos(window).len(), 1);
    assert_eq!(script.lines().len(), 1);
}

#[test]
fn undo_takes_a_newer_local_close_before_the_origins_one() {
    let (mut viewer, _) = terminated(&undo_result(), true, Vec::new());
    let window = viewer.fixture.window;
    let workspace = viewer.fixture.workspace;
    let local = viewer.fixture.add_session(workspace);
    assert!(viewer.fixture.store_mut().unwrap().soft_close_session(local));
    let origin = ActionOrigin { window, quick: false };

    viewer.fixture.core.perform_builtin(origin, BuiltinAction::UndoClose);

    assert!(viewer.fixture.store().session(local).is_some());
    assert_eq!(viewer.fixture.core.attached_undos(window).len(), 1);
    assert!(viewer.fixture.core.undo_origin_close_if_newer(window));
    assert!(viewer.fixture.core.attached_undos(window).is_empty());
}

#[test]
fn an_origin_undo_is_ordered_by_when_its_terminate_was_asked_for() {
    let (mut viewer, _) = terminated(&undo_result(), true, Vec::new());
    let window = viewer.fixture.window;
    let early = AttachedUndo {
        host: "origin".to_owned(),
        peer: ngterm_proto::RemotePeer::Ngterm,
        undo_id: "u0".to_owned(),
        sessions: vec!["S0".to_owned()],
        initiated: 0,
    };
    viewer.fixture.core.note_attached_undo(early, window);

    let ids: Vec<String> = viewer
        .fixture
        .core
        .attached_undos(window)
        .into_iter()
        .map(|undo| undo.undo_id)
        .collect();

    assert_eq!(ids, ["u0", "u1"]);
}

#[test]
fn an_origin_undo_leaves_by_itself_when_its_grace_ends() {
    let (mut viewer, _) = terminated(&undo_result(), true, Vec::new());
    let window = viewer.fixture.window;
    let start = Instant::now();
    viewer.fixture.core.remote.clock = Box::new(move || start + Duration::from_secs(4));
    let undo_enabled = viewer
        .fixture
        .core
        .palette_context(window)
        .has(PaletteFacts::HAS_PENDING_CLOSE);

    viewer.fixture.core.remote_tick(start + Duration::from_secs(4));

    assert!(viewer.fixture.core.attached_undos(window).is_empty());
    assert!(!undo_enabled);
    assert!(!viewer.fixture.core.undo_origin_close_if_newer(window));
}

#[test]
fn an_attached_undo_enables_undo_and_an_attached_entry_enables_reopen() {
    let (viewer, _) = terminated(&undo_result(), true, Vec::new());
    let window = viewer.fixture.window;
    let context = viewer.fixture.core.palette_context(window);
    assert!(context.has(PaletteFacts::HAS_PENDING_CLOSE));
    assert!(viewer.fixture.core.library().recent_closed_items().is_empty());
    assert!(context.has(PaletteFacts::HAS_RECENT_CLOSED));
}

// MARK: - menus

#[test]
fn open_recent_lists_the_attached_rows_under_their_host() {
    let (viewer, _) = terminated(&closed(), false, Vec::new());
    let id = entry(&viewer);
    let recent = viewer.fixture.core.recent_entries(viewer.fixture.window);
    assert_eq!(recent.remote.len(), 1);
    assert_eq!(
        (recent.remote[0].id, recent.remote[0].title.as_str()),
        (id, "build - origin")
    );
    assert!(!recent.is_empty());
}

#[test]
fn reopen_last_closed_and_the_menu_entry_attach_the_newest_attached_row_again() {
    for menu in [false, true] {
        let (mut viewer, script) = terminated(&closed(), false, Vec::new());
        let window = viewer.fixture.window;
        let id = entry(&viewer);
        assert_eq!(
            viewer.fixture.core.newest_attached_recent().map(|item| item.id),
            Some(id)
        );
        script.push(tree(&[ORIGIN_SESSION]));

        if menu {
            viewer
                .fixture
                .core
                .perform_menu_list(window, MenuListAction::OpenRecent(id));
        } else {
            viewer
                .fixture
                .core
                .perform_builtin(ActionOrigin { window, quick: false }, BuiltinAction::ReopenRecent);
        }
        let mut ticks = 0;
        while shown(&viewer).is_none() && ticks < 400 {
            viewer.fixture.core.remote_tick(Instant::now());
            std::thread::sleep(Duration::from_millis(5));
            ticks += 1;
        }

        assert!(shown(&viewer).is_some(), "menu: {menu}");
        assert!(entries(&viewer).is_empty(), "menu: {menu}");
        assert!(viewer.fixture.store().can_navigate_history(false), "menu: {menu}");
    }
}

// MARK: - recording

/// An attached row, its stream up, with no ssh call answered.
fn attached_row() -> Viewer {
    let mut viewer = viewer_with(false);
    viewer.connect_listing(&["layout"], &json!({}));
    viewer.fixture.core.set_remote_runner(Arc::new(Script::default()));
    viewer
}

#[test]
fn a_plain_close_of_an_attached_row_records_its_entry_and_no_local_one() {
    let mut viewer = attached_row();
    let row = viewer.session;
    let at = viewer
        .fixture
        .order(viewer.fixture.workspace)
        .iter()
        .position(|id| *id == row)
        .unwrap();

    let response = viewer
        .fixture
        .session(SessionCmd::Close, Some(&wire(row)), args(|_| {}));

    assert!(response.ok, "{response:?}");
    assert!(viewer.fixture.core.library().recent_closed_items().is_empty());
    let items = viewer.fixture.core.library().remote_recent_closed_items();
    assert_eq!(items.len(), 1);
    let item = &items[0];
    assert_eq!(
        (item.host.as_str(), item.origin_session_id.as_str()),
        ("origin", ORIGIN_SESSION)
    );
    assert_eq!(item.placement.workspace_id, viewer.fixture.workspace);
    assert_eq!(item.placement.session_index, at);
    assert_eq!(item.origin_recent_id, None);
}

#[test]
fn undoing_a_close_of_an_attached_row_drops_its_entry() {
    let mut viewer = attached_row();
    let row = viewer.session;
    let response = viewer
        .fixture
        .session(SessionCmd::Close, Some(&wire(row)), args(|a| a.undoable = Some(true)));
    assert!(response.ok, "{response:?}");
    assert_eq!(entries(&viewer).len(), 1);

    assert!(viewer.fixture.store_mut().unwrap().undo_pending_close(None));

    assert!(entries(&viewer).is_empty());
    assert!(viewer.fixture.store().session(row).is_some());
}

#[test]
fn a_workspace_close_records_its_attached_rows_and_its_undo_drops_them() {
    let mut viewer = attached_row();
    let row = viewer.session;
    let (workspace, _) = viewer.fixture.add_workspace("remote", 1);
    assert!(viewer.fixture.store_mut().unwrap().move_session(row, workspace, None));

    assert!(viewer.fixture.store_mut().unwrap().soft_remove_workspace(workspace));

    let items = viewer.fixture.core.library().remote_recent_closed_items();
    assert_eq!(items.len(), 1);
    assert!(items[0].close_id.is_some());
    assert_eq!(items[0].placement.workspace_id, workspace);
    assert!(viewer.fixture.store_mut().unwrap().undo_pending_close(None));
    assert!(entries(&viewer).is_empty());
}

#[test]
fn a_terminate_of_one_session_notes_the_origins_entry() {
    let result = json!({"closed": [ORIGIN_SESSION], "recentID": "r1"});
    let (viewer, _) = terminated(&result, false, Vec::new());
    let items = viewer.fixture.core.library().remote_recent_closed_items();
    assert_eq!(items[0].origin_recent_id.as_deref(), Some("r1"));
}

/// An origin that answers each ssh call only when the test hands it the reply.
struct Gated(Mutex<std::sync::mpsc::Receiver<RemoteCommandResult>>);

impl RemoteCommandRunner for Gated {
    fn run(&self, _argv: &[String], _deadline: Duration) -> RemoteCommandResult {
        self.0.lock().unwrap().recv().unwrap()
    }
}

#[test]
fn a_terminate_whose_ended_frame_comes_before_its_reply_closes_the_row_and_records_its_entry() {
    let mut viewer = viewer_with(false);
    viewer.connect_listing(&["layout", "ended"], &json!({}));
    let (reply, replies) = std::sync::mpsc::channel();
    viewer
        .fixture
        .core
        .set_remote_runner(Arc::new(Gated(Mutex::new(replies))));
    let row = wire(viewer.session);
    let pending = viewer.fixture.core.begin(&ngterm_proto::Request {
        target: Some(row.clone()),
        args: Some(args(|_| {})),
        ..ngterm_proto::Request::new(Command::Session(SessionCmd::Terminate))
    });
    assert!(matches!(pending, crate::dispatch::Dispatched::Pending { .. }));

    viewer.frame(json!({"kind": "ended"}));
    let waiting = viewer
        .fixture
        .core
        .library()
        .held_session(viewer.session)
        .and_then(Session::remote_presentation)
        .is_some_and(|state| !state.origin_ended);
    assert!(waiting, "the row waits for the terminate's reply");
    reply
        .send(ok(&json!({"closed": [ORIGIN_SESSION], "recentID": "r1"})))
        .unwrap();
    let response = pending.finish_now(&mut viewer.fixture.core);

    assert!(response.ok, "{response:?}");
    assert_eq!(response.result.unwrap()["closed"], json!([row]));
    let items = viewer.fixture.core.library().remote_recent_closed_items();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].origin_recent_id.as_deref(), Some("r1"));
}

#[test]
fn a_row_whose_ended_a_terminate_holds_shows_no_ended_notice_when_its_pane_stops() {
    let mut viewer = viewer_with(false);
    viewer.connect_listing(&["layout", "ended"], &json!({}));
    let (reply, replies) = std::sync::mpsc::channel();
    viewer
        .fixture
        .core
        .set_remote_runner(Arc::new(Gated(Mutex::new(replies))));
    let row = wire(viewer.session);
    let pending = viewer.fixture.core.begin(&ngterm_proto::Request {
        target: Some(row.clone()),
        args: Some(args(|_| {})),
        ..ngterm_proto::Request::new(Command::Session(SessionCmd::Terminate))
    });
    viewer.frame(json!({"kind": "ended"}));
    let pane = wire(viewer.session().pane_identity);

    viewer.fixture.core.pane_held(viewer.session, &pane);

    assert!(viewer.fixture.core.pane_notice(&pane, Instant::now()).is_none());
    reply
        .send(ok(&json!({"closed": [ORIGIN_SESSION], "recentID": "r1"})))
        .unwrap();
    let response = pending.finish_now(&mut viewer.fixture.core);
    assert_eq!(response.result.unwrap()["closed"], json!([row]));
}

#[test]
fn a_failed_terminate_ends_the_row_whose_ended_frame_it_held() {
    let mut viewer = viewer_with(false);
    viewer.connect_listing(&["layout", "ended"], &json!({}));
    let (reply, replies) = std::sync::mpsc::channel();
    viewer
        .fixture
        .core
        .set_remote_runner(Arc::new(Gated(Mutex::new(replies))));
    let pending = viewer.fixture.core.begin(&ngterm_proto::Request {
        target: Some(wire(viewer.session)),
        args: Some(args(|_| {})),
        ..ngterm_proto::Request::new(Command::Session(SessionCmd::Terminate))
    });
    viewer.frame(json!({"kind": "ended"}));
    reply
        .send(RemoteCommandResult {
            status: 255,
            stdout: String::new(),
            stderr: "ssh: connect to host o: Connection refused".to_owned(),
        })
        .unwrap();
    let response = pending.finish_now(&mut viewer.fixture.core);

    assert!(!response.ok, "{response:?}");
    let ended = viewer
        .fixture
        .core
        .library()
        .held_session(viewer.session)
        .and_then(Session::remote_presentation)
        .is_none_or(|state| state.origin_ended);
    assert!(ended, "the held ended ends the row once the terminate settles");
    assert!(viewer.fixture.core.library().remote_recent_closed_items().is_empty());
}

/// Resumes each of `pending` once its answer can have come, until one is done; returns it and the rest.
fn first_done(core: &mut crate::Core, pending: Vec<Dispatched>) -> (Response, Vec<Dispatched>) {
    let mut pending = pending;
    for _ in 0..400 {
        let mut waiting = Vec::new();
        let mut done = None;
        for flow in pending {
            match flow {
                Dispatched::Done(response) if done.is_none() => done = Some(response),
                Dispatched::Pending { resume, .. } if done.is_none() => waiting.push(resume(core)),
                other => waiting.push(other),
            }
        }
        if let Some(response) = done {
            return (response, waiting);
        }
        pending = waiting;
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("no terminate settled");
}

#[test]
fn a_terminate_that_fails_while_another_holds_the_row_leaves_its_ended_held() {
    let mut viewer = viewer_with(false);
    viewer.connect_listing(&["layout", "ended"], &json!({}));
    let (reply, replies) = std::sync::mpsc::channel();
    viewer
        .fixture
        .core
        .set_remote_runner(Arc::new(Gated(Mutex::new(replies))));
    let row = wire(viewer.session);
    let terminate = |core: &mut crate::Core| {
        core.begin(&ngterm_proto::Request {
            target: Some(row.clone()),
            args: Some(args(|_| {})),
            ..ngterm_proto::Request::new(Command::Session(SessionCmd::Terminate))
        })
    };
    let pending = vec![terminate(&mut viewer.fixture.core), terminate(&mut viewer.fixture.core)];
    viewer.frame(json!({"kind": "ended"}));
    reply
        .send(RemoteCommandResult {
            status: 255,
            stdout: String::new(),
            stderr: "ssh: connect to host o: Connection refused".to_owned(),
        })
        .unwrap();

    let (failed, pending) = first_done(&mut viewer.fixture.core, pending);

    assert!(!failed.ok, "{failed:?}");
    let waiting = viewer
        .fixture
        .core
        .library()
        .held_session(viewer.session)
        .and_then(Session::remote_presentation)
        .is_some_and(|state| !state.origin_ended);
    assert!(waiting, "the other terminate still holds the row");
    reply
        .send(ok(&json!({"closed": [ORIGIN_SESSION], "recentID": "r1"})))
        .unwrap();
    let (closed, _) = first_done(&mut viewer.fixture.core, pending);
    assert!(closed.ok, "{closed:?}");
    assert_eq!(closed.result.unwrap()["closed"], json!([row]));
    assert_eq!(viewer.fixture.core.library().remote_recent_closed_items().len(), 1);
}

#[test]
fn undo_close_undoes_the_terminate_on_its_origin_when_no_local_close_is_newer() {
    let (mut viewer, script) = terminated(
        &undo_result(),
        true,
        vec![ok(&json!({"id": "u1"})), tree(&[ORIGIN_SESSION])],
    );
    let window = viewer.fixture.window;

    viewer
        .fixture
        .core
        .perform_builtin(ActionOrigin { window, quick: false }, BuiltinAction::UndoClose);

    let mut ticks = 0;
    while shown(&viewer).is_none() && ticks < 400 {
        viewer.fixture.core.remote_tick(Instant::now());
        std::thread::sleep(Duration::from_millis(5));
        ticks += 1;
    }
    assert!(shown(&viewer).is_some());
    let lines = script.lines();
    assert!(carries(&lines[1], &["session", "undo", "--target", "u1"]), "{lines:?}");
    assert!(viewer.fixture.core.attached_undos(window).is_empty());
}

const SECOND_SESSION: &str = "0A0B0C0D-0000-0000-0000-00000000000B";

fn row_of(viewer: &Viewer, session: &str) -> Option<Uuid> {
    let rows = viewer.fixture.store();
    rows.sessions()
        .find(|row| AttachedOrigin::of(row).is_some_and(|origin| origin.session == session))
        .map(Session::id)
}

/// Runs the remote tick until `done`.
fn tick_until(viewer: &mut Viewer, done: impl Fn(&Viewer) -> bool) {
    for _ in 0..400 {
        if done(viewer) {
            return;
        }
        viewer.fixture.core.remote_tick(Instant::now());
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("the remote tick got nowhere");
}

/// Two attached rows of a workspace that is gone, with an undo of their terminate kept, on an origin that answers when
/// the test says so.
fn two_terminated() -> (Viewer, std::sync::mpsc::Sender<RemoteCommandResult>) {
    let mut viewer = viewer_with(false);
    let script = Arc::new(Script::default());
    script.push(tree(&[ORIGIN_SESSION, SECOND_SESSION]));
    viewer.fixture.core.set_remote_runner(script);
    let attached = super::viewer::attach(&mut viewer.fixture.core, Some("origin"), Some(SECOND_SESSION));
    assert!(attached.ok, "{attached:?}");
    let rows = [viewer.session, row_of(&viewer, SECOND_SESSION).unwrap()];
    let (gone, _) = viewer.fixture.add_workspace("gone", 0);
    let store = viewer.fixture.store_mut().unwrap();
    for row in rows {
        assert!(store.move_session(row, gone, None));
        store.close_session(row);
    }
    store.remove_workspace(gone);
    assert_eq!(entries(&viewer).len(), 2);

    let window = viewer.fixture.window;
    let undo = AttachedUndo {
        host: "origin".to_owned(),
        peer: ngterm_proto::RemotePeer::Ngterm,
        undo_id: "u1".to_owned(),
        sessions: vec![ORIGIN_SESSION.to_owned(), SECOND_SESSION.to_owned()],
        initiated: u64::MAX,
    };
    viewer.fixture.core.note_attached_undo(undo, window);
    let (reply, replies) = std::sync::mpsc::channel();
    viewer
        .fixture
        .core
        .set_remote_runner(Arc::new(Gated(Mutex::new(replies))));
    (viewer, reply)
}

/// Upstream's `visitAttached`: the rows attach unselected, and the last one is visited from where the person is then.
#[test]
fn an_undo_of_two_attached_rows_is_one_visit_from_where_the_person_went_meanwhile() {
    for second_attaches in [true, false] {
        let (mut viewer, reply) = two_terminated();
        let (window, start) = (viewer.fixture.window, viewer.fixture.sessions[0]);
        viewer.fixture.store_mut().unwrap().select_session(Some(start));
        let (_, elsewhere) = viewer.fixture.add_workspace("elsewhere", 1);
        viewer.fixture.store_mut().unwrap().select_session(Some(start));
        let origin = ActionOrigin { window, quick: false };
        viewer.fixture.core.perform_builtin(origin, BuiltinAction::UndoClose);
        reply.send(ok(&json!({"id": "u1"}))).unwrap();
        reply.send(tree(&[ORIGIN_SESSION, SECOND_SESSION])).unwrap();
        tick_until(&mut viewer, |viewer| row_of(viewer, ORIGIN_SESSION).is_some());
        assert_eq!(viewer.fixture.selected(), Some(start), "no row is selected on the way");

        let click = SidebarAction::SelectSessions {
            active: elsewhere[0],
            selection: vec![elsewhere[0]],
        };
        assert!(viewer.fixture.core.sidebar_action(window, click));
        let answer = if second_attaches {
            tree(&[ORIGIN_SESSION, SECOND_SESSION])
        } else {
            printed(&json!({"ok": false, "error": "gone"}))
        };
        reply.send(answer).unwrap();
        tick_until(&mut viewer, |viewer| viewer.fixture.selected() != Some(elsewhere[0]));

        let first = row_of(&viewer, ORIGIN_SESSION).unwrap();
        let last = row_of(&viewer, SECOND_SESSION);
        assert_eq!(last.is_some(), second_attaches);
        assert_eq!(viewer.fixture.selected(), Some(last.unwrap_or(first)));
        assert!(viewer.fixture.core.pane_focus_requested(last.unwrap_or(first)));
        let order = viewer.fixture.order(viewer.fixture.workspace);
        assert!(order.contains(&first));
        assert!(last.is_none_or(|last| order.contains(&last)), "the rows stay together");
        for visited in [elsewhere[0], start] {
            viewer.fixture.core.perform_builtin(origin, BuiltinAction::SessionBack);
            assert_eq!(
                viewer.fixture.selected(),
                Some(visited),
                "both attach: {second_attaches}"
            );
        }
        assert!(!viewer.fixture.store().can_navigate_history(false));
    }
}
