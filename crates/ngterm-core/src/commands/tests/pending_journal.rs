//! `ngterm-headless`'s `pending-closes.json`, ported from upstream's `ServerActionsRecentTests.swift` journal cases.

use std::path::Path;

use ngterm_proto::command::SessionCmd;
use ngterm_proto::{Args, Response};
use serde_json::{Value, json};
use uuid::Uuid;

use super::live::live;
use super::recent::{ReadOnly, persistent_core};
use super::{args, wire};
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
fn a_close_the_journal_cannot_record_is_final_and_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let mut live = live();
    live.fixture.core.keep_pending_close_journal(dir.path()).unwrap();
    let session = live.session;
    let _guard = ReadOnly::new(dir.path());

    let closed = live
        .fixture
        .session(SessionCmd::Close, Some(&wire(session)), undoable());

    let receipt = result(&closed);
    assert_eq!(receipt["undoable"], json!(false));
    assert!(receipt.get("undoID").is_none(), "{receipt}");
    assert!(live.fixture.store().pending_close_session(session).is_none());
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
