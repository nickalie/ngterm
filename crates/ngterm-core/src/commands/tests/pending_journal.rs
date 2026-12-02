//! `ngterm-headless`'s `pending-closes.json`, ported from upstream's `ServerActionsRecentTests.swift` journal cases.

use std::path::Path;

use ngterm_proto::command::{RecentCmd, SessionCmd};
use ngterm_proto::{Args, Response};
use serde_json::{Value, json};
use uuid::Uuid;

use super::live::live;
use super::recent::{ReadOnly, persistent_core};
use super::{args, wire};
use crate::commands::recent::CHANGE_NOT_SAVED;
use crate::live::daemon_name;
use crate::model::NewSession;
use crate::persist::pending_closes::PENDING_CLOSES_FILE_NAME;

fn journal(dir: &Path) -> Value {
    serde_json::from_slice(&std::fs::read(dir.join(PENDING_CLOSES_FILE_NAME)).unwrap()).unwrap()
}

fn undoable() -> Args {
    args(|a| a.undoable = Some(true))
}

fn result(response: &Response) -> &Value {
    assert!(response.ok, "{response:?}");
    response.result.as_ref().unwrap()
}

#[test]
fn an_undoable_close_is_journaled_until_it_is_undone_or_final() {
    let dir = tempfile::tempdir().unwrap();
    let mut live = live();
    live.fixture.core.keep_pending_close_journal(dir.path()).unwrap();
    let session = live.session;

    let closed = live
        .fixture
        .session(SessionCmd::Close, Some(&wire(session)), undoable());
    let undo_id = result(&closed)["undoID"].as_str().unwrap().to_owned();
    assert_eq!(journal(dir.path()), json!([{"session": session, "panes": [live.left]}]));

    let undone = live.fixture.session(SessionCmd::Undo, Some(&undo_id), Args::default());
    assert!(undone.ok, "{undone:?}");
    let _ = live.fixture.core.commit();
    assert_eq!(journal(dir.path()), json!([]));

    live.fixture
        .session(SessionCmd::Close, Some(&wire(session)), undoable());
    assert_eq!(journal(dir.path()).as_array().map(Vec::len), Some(1));
    live.fixture.core.library_mut().finalize_all_pending_closes();
    let _ = live.fixture.core.commit();
    assert_eq!(journal(dir.path()), json!([]));
}

#[test]
fn a_close_the_journal_cannot_record_is_final_and_leaves_other_pending_closes_alone() {
    let dir = tempfile::tempdir().unwrap();
    let mut live = live();
    live.fixture.core.keep_pending_close_journal(dir.path()).unwrap();
    let session = live.session;
    let earlier = live.fixture.add_session(live.fixture.workspace);
    let earlier_closed = live
        .fixture
        .session(SessionCmd::Close, Some(&wire(earlier)), undoable());
    let earlier_undo = result(&earlier_closed)["undoID"].as_str().unwrap().to_owned();
    let _guard = ReadOnly::new(dir.path());

    let closed = live
        .fixture
        .session(SessionCmd::Close, Some(&wire(session)), undoable());

    let receipt = result(&closed);
    assert_eq!(receipt["undoable"], json!(false));
    assert!(receipt.get("undoID").is_none(), "{receipt}");
    assert!(receipt["recentID"].is_string(), "{receipt}");
    assert!(live.fixture.store().pending_close_session(session).is_none());
    assert_eq!(
        live.fixture.store().pending_close_id(earlier).map(wire),
        Some(earlier_undo),
        "the earlier close stays undoable"
    );
    let _ = live.fixture.core.commit();
    assert!(
        live.host.kills().contains(&(daemon_name(live.left), true)),
        "made final at once"
    );
}

#[test]
fn the_next_start_finishes_the_closes_a_crash_left_pending() {
    let dir = tempfile::tempdir().unwrap();
    let mut live = live();
    let held = live.fixture.sessions[0];
    let workspace = live.fixture.workspace;
    let companion = {
        let store = live.fixture.store_mut().unwrap();
        let spec = NewSession {
            parent: Some(held),
            ..NewSession::at_cwd("/tmp")
        };
        store.add_session(workspace, spec).unwrap()
    };
    let gone_pane = Uuid::new_v4();
    let entries = json!([
        {"session": held, "panes": [live.left]},
        {"session": companion, "panes": []},
        {"session": Uuid::new_v4(), "panes": [gone_pane]},
    ]);
    std::fs::write(dir.path().join(PENDING_CLOSES_FILE_NAME), entries.to_string()).unwrap();
    let recent_before = live.fixture.store().recent_closed_items().len();

    live.fixture.core.keep_pending_close_journal(dir.path()).unwrap();

    let store = live.fixture.store();
    assert!(store.session(held).is_none());
    assert!(store.session(companion).is_none());
    assert_eq!(
        store.recent_closed_items().len(),
        recent_before,
        "no second Open Recent entry"
    );
    let killed = live.host.kills();
    assert!(killed.contains(&(daemon_name(live.left), true)), "{killed:?}");
    assert!(killed.contains(&(daemon_name(gone_pane), true)), "{killed:?}");
    assert_eq!(journal(dir.path()), json!([]));
}

#[test]
fn an_unreadable_journal_refuses_the_start_and_stays() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(PENDING_CLOSES_FILE_NAME);
    std::fs::write(&path, "{not json").unwrap();
    let mut live = live();

    let error = live.fixture.core.keep_pending_close_journal(dir.path()).unwrap_err();

    assert!(
        error.starts_with("pending-closes.json cannot be read, left untouched: "),
        "{error}"
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "{not json");
}

/// A persistent core over `state` with a second session in its seeded window, keeping its journal in `journal`.
fn journaled_core(state: &Path, journal: &Path) -> (crate::Core, Uuid, Uuid) {
    let (mut core, window) = persistent_core(state);
    let store = core.library_mut().store_mut(window).unwrap();
    let workspace = store.workspaces()[0].id();
    let first = store.sessions().next().unwrap().id();
    let second = store.add_session(workspace, NewSession::at_cwd("/tmp")).unwrap();
    let _ = core.commit();
    core.keep_pending_close_journal(journal).unwrap();
    (core, first, second)
}

fn send_session(core: &mut crate::Core, cmd: SessionCmd, target: &str, args: Args) -> Response {
    super::send(core, ngterm_proto::Command::Session(cmd), Some(target), args)
}

#[test]
fn a_close_while_the_windows_are_unsaved_is_final_and_the_journal_keeps_its_last_entries() {
    let state = tempfile::tempdir().unwrap();
    let journal_dir = tempfile::tempdir().unwrap();
    let (mut core, first, second) = journaled_core(state.path(), journal_dir.path());
    let earlier = send_session(&mut core, SessionCmd::Close, &wire(first), undoable());
    assert_eq!(result(&earlier)["undoable"], json!(true));
    let before = journal(journal_dir.path());
    let windows = state.path().join(crate::persist::library::WINDOWS_SUBDIRECTORY);
    let _guard = ReadOnly::new(&windows);
    assert!(!core.save_windows());

    let closed = send_session(&mut core, SessionCmd::Close, &wire(second), undoable());

    let receipt = result(&closed);
    assert_eq!(receipt["undoable"], json!(false));
    assert!(receipt.get("undoID").is_none(), "{receipt}");
    let _ = core.commit();
    assert_eq!(journal(journal_dir.path()), before);
}

#[test]
fn an_undo_whose_windows_cannot_be_written_is_refused_and_recent_closed_keeps_the_session() {
    let state = tempfile::tempdir().unwrap();
    let journal_dir = tempfile::tempdir().unwrap();
    let (mut core, first, _) = journaled_core(state.path(), journal_dir.path());
    let closed = send_session(&mut core, SessionCmd::Close, &wire(first), undoable());
    let undo_id = result(&closed)["undoID"].as_str().unwrap().to_owned();
    let recent_id = result(&closed)["recentID"].as_str().unwrap().to_owned();
    let windows = state.path().join(crate::persist::library::WINDOWS_SUBDIRECTORY);
    let _guard = ReadOnly::new(&windows);

    let undone = send_session(&mut core, SessionCmd::Undo, &undo_id, Args::default());

    assert!(!undone.ok);
    assert_eq!(undone.error.as_deref(), Some(CHANGE_NOT_SAVED));
    let _ = core.commit();
    let on_disk = crate::persist::recent_closed::RecentClosedStore::new(state.path()).load();
    assert!(on_disk.iter().any(|item| wire(item.id) == recent_id), "{on_disk:?}");
}

#[test]
fn an_undo_whose_journal_cannot_be_written_is_refused_and_recent_closed_keeps_the_session() {
    let state = tempfile::tempdir().unwrap();
    let journal_dir = tempfile::tempdir().unwrap();
    let (mut core, first, _) = journaled_core(state.path(), journal_dir.path());
    let closed = send_session(&mut core, SessionCmd::Close, &wire(first), undoable());
    let undo_id = result(&closed)["undoID"].as_str().unwrap().to_owned();
    let recent_id = result(&closed)["recentID"].as_str().unwrap().to_owned();
    let _guard = ReadOnly::new(journal_dir.path());

    let undone = send_session(&mut core, SessionCmd::Undo, &undo_id, Args::default());

    assert_eq!(undone.error.as_deref(), Some(CHANGE_NOT_SAVED));
    let _ = core.commit();
    let on_disk = crate::persist::recent_closed::RecentClosedStore::new(state.path()).load();
    assert!(on_disk.iter().any(|item| wire(item.id) == recent_id), "{on_disk:?}");
}

#[test]
fn an_undo_that_is_written_answers_its_undo_id() {
    let state = tempfile::tempdir().unwrap();
    let journal_dir = tempfile::tempdir().unwrap();
    let (mut core, first, _) = journaled_core(state.path(), journal_dir.path());
    let closed = send_session(&mut core, SessionCmd::Close, &wire(first), undoable());
    let undo_id = result(&closed)["undoID"].as_str().unwrap().to_owned();

    let undone = send_session(&mut core, SessionCmd::Undo, &undo_id, Args::default());

    assert_eq!(result(&undone)["id"], json!(undo_id));
    assert_eq!(journal(journal_dir.path()), json!([]));
}

/// A state directory with its seeded window, and a journal naming that window's session.
fn crashed_state(journal: &Path) -> (tempfile::TempDir, crate::Core, String) {
    let state = tempfile::tempdir().unwrap();
    let (core, window) = persistent_core(state.path());
    let session = core.library().store(window).unwrap().sessions().next().unwrap().id();
    let entries = json!([{"session": session, "panes": []}]).to_string();
    std::fs::write(journal.join(PENDING_CLOSES_FILE_NAME), &entries).unwrap();
    (state, core, entries)
}

#[test]
fn a_start_that_cannot_save_the_finished_closes_refuses_and_keeps_the_journal() {
    let journal_dir = tempfile::tempdir().unwrap();
    let (state, mut core, entries) = crashed_state(journal_dir.path());
    let _guard = ReadOnly::new(state.path());

    let error = core.keep_pending_close_journal(journal_dir.path()).unwrap_err();

    assert_eq!(error, "the windows without the closed sessions could not be saved");
    let path = journal_dir.path().join(PENDING_CLOSES_FILE_NAME);
    assert_eq!(std::fs::read_to_string(path).unwrap(), entries);
}

#[test]
fn a_start_that_cannot_empty_the_journal_refuses() {
    let journal_dir = tempfile::tempdir().unwrap();
    let (_state, mut core, _) = crashed_state(journal_dir.path());
    let _guard = ReadOnly::new(journal_dir.path());

    let error = core.keep_pending_close_journal(journal_dir.path()).unwrap_err();

    assert_eq!(error, "pending-closes.json could not be cleared");
}

fn recent_ids_on_disk(state: &Path) -> Vec<Uuid> {
    crate::persist::recent_closed::RecentClosedStore::new(state)
        .load()
        .iter()
        .map(|item| item.id)
        .collect()
}

#[test]
fn a_reopen_whose_windows_cannot_be_written_is_refused_and_recent_closed_keeps_the_entry() {
    let state = tempfile::tempdir().unwrap();
    let journal_dir = tempfile::tempdir().unwrap();
    let (mut core, first, _) = journaled_core(state.path(), journal_dir.path());
    let closed = send_session(&mut core, SessionCmd::Close, &wire(first), undoable());
    let recent_id = result(&closed)["recentID"].as_str().unwrap().to_owned();
    let windows = state.path().join(crate::persist::library::WINDOWS_SUBDIRECTORY);
    let _guard = ReadOnly::new(&windows);

    let reopened = super::send(
        &mut core,
        ngterm_proto::Command::Recent(RecentCmd::Open),
        Some(&recent_id),
        Args::default(),
    );

    assert_eq!(reopened.error.as_deref(), Some(CHANGE_NOT_SAVED));
    let _ = core.commit();
    let in_memory: Vec<String> = core
        .library()
        .recent_closed_items()
        .iter()
        .map(|item| wire(item.id))
        .collect();
    assert!(in_memory.contains(&recent_id), "{in_memory:?}");
    let on_disk: Vec<String> = recent_ids_on_disk(state.path()).into_iter().map(wire).collect();
    assert!(on_disk.contains(&recent_id), "{on_disk:?}");
}

#[test]
fn a_batch_close_without_undoable_the_journal_cannot_record_is_final() {
    let state = tempfile::tempdir().unwrap();
    let journal_dir = tempfile::tempdir().unwrap();
    let (mut core, first, second) = journaled_core(state.path(), journal_dir.path());
    let window = core.library().open_ids()[0];
    let workspace = core.library().store(window).unwrap().workspaces()[0].id();
    core.library_mut()
        .store_mut(window)
        .unwrap()
        .add_session(workspace, NewSession::at_cwd("/tmp"))
        .unwrap();
    let windows = state.path().join(crate::persist::library::WINDOWS_SUBDIRECTORY);
    let _guard = ReadOnly::new(&windows);
    assert!(!core.save_windows());

    let targets = args(|a| a.targets = Some(vec![wire(first), wire(second)]));
    let closed = super::send(
        &mut core,
        ngterm_proto::Command::Session(SessionCmd::Close),
        None,
        targets,
    );

    assert_eq!(result(&closed)["affected"], json!(2));
    let store = core.library().store(window).unwrap();
    assert!(store.pending_close_session(first).is_none());
    assert!(store.pending_close_session(second).is_none());
}

#[test]
fn a_refused_undo_puts_back_every_entry_of_a_batch_in_order() {
    let state = tempfile::tempdir().unwrap();
    let journal_dir = tempfile::tempdir().unwrap();
    let (mut core, first, second) = journaled_core(state.path(), journal_dir.path());
    let window = core.library().open_ids()[0];
    let workspace = core.library().store(window).unwrap().workspaces()[0].id();
    core.library_mut()
        .store_mut(window)
        .unwrap()
        .add_session(workspace, NewSession::at_cwd("/tmp"))
        .unwrap();
    let batch = args(|a| {
        a.targets = Some(vec![wire(first), wire(second)]);
        a.undoable = Some(true);
    });
    let closed = super::send(
        &mut core,
        ngterm_proto::Command::Session(SessionCmd::Close),
        None,
        batch,
    );
    let undo_id = result(&closed)["undoID"].as_str().unwrap().to_owned();
    let _ = core.commit();
    let before: Vec<Uuid> = core
        .library()
        .recent_closed_items()
        .iter()
        .map(|item| item.id)
        .collect();
    assert!(before.len() >= 2, "{before:?}");
    let _guard = ReadOnly::new(journal_dir.path());

    let undone = send_session(&mut core, SessionCmd::Undo, &undo_id, Args::default());

    assert_eq!(undone.error.as_deref(), Some(CHANGE_NOT_SAVED));
    let _ = core.commit();
    let in_memory: Vec<Uuid> = core
        .library()
        .recent_closed_items()
        .iter()
        .map(|item| item.id)
        .collect();
    assert_eq!(in_memory, before);
    assert_eq!(recent_ids_on_disk(state.path()), before);
}

#[test]
fn without_a_journal_an_unsaved_window_keeps_closes_undoable_and_undo_answers() {
    let state = tempfile::tempdir().unwrap();
    let (mut core, window) = persistent_core(state.path());
    let store = core.library_mut().store_mut(window).unwrap();
    let workspace = store.workspaces()[0].id();
    let session = store.add_session(workspace, NewSession::at_cwd("/tmp")).unwrap();
    let _ = core.commit();
    let windows = state.path().join(crate::persist::library::WINDOWS_SUBDIRECTORY);
    let _guard = ReadOnly::new(&windows);
    assert!(!core.save_windows());

    let closed = send_session(&mut core, SessionCmd::Close, &wire(session), undoable());

    let receipt = result(&closed);
    assert_eq!(receipt["undoable"], json!(true));
    let undo_id = receipt["undoID"].as_str().unwrap().to_owned();
    let undone = send_session(&mut core, SessionCmd::Undo, &undo_id, Args::default());
    assert_eq!(result(&undone)["id"], json!(undo_id));
}
