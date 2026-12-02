//! A remote window's Recent Closed and undo (upstream's `AppActions+RemoteCatalogTests` history cases and
//! `ControlServerRemoteActionsTests` `historyRoute`): its server keeps both, so Terminate keeps the close undoable there,
//! undo and Reopen send to it, and Open Recent shows its list.

use ngterm_proto::ControlRecentItem;

use super::*;
use crate::commands::notify::NotificationEffect;
use crate::menu_lists::MenuListAction;
use crate::palette_catalog::PaletteFacts;
use crate::remote::catalog::{RemoteClose, RemoteWindowFacts};

fn item(kind: &str, title: &str) -> ControlRecentItem {
    ControlRecentItem {
        id: wire(Uuid::new_v4()),
        kind: kind.to_owned(),
        title: title.to_owned(),
        subtitle: Some("w".to_owned()),
        closed_at: 1.0,
        workspace_id: wire(Uuid::new_v4()),
        session_ids: Vec::new(),
        host: None,
    }
}

impl Remote {
    /// A connected remote window whose server's catalog lists `rows` and, with `recent`, keeps a Recent Closed list.
    fn keeping(rows: Vec<frames::CatalogSession>, recent: Option<Vec<ControlRecentItem>>) -> Self {
        let mut remote = Self::opened(&server_version());
        let mut catalog = snapshot(vec![workspace(Uuid::new_v4(), "w", rows)]);
        catalog.recent = recent;
        remote.snapshot(catalog);
        remote
    }

    fn origin(&self) -> ActionOrigin {
        ActionOrigin {
            window: self.window,
            quick: false,
        }
    }

    fn builtin(&mut self, action: BuiltinAction) {
        let origin = self.origin();
        self.fixture.core.perform_builtin(origin, action);
        self.settle_actions();
    }

    /// The catalog reaches the revision of every receipt the server answered, settling each operation it holds.
    fn catch_up(&mut self) {
        let at = self
            .fixture
            .core
            .window_catalog(self.window)
            .map_or(0, |catalog| catalog.rev);
        let rev = *self.runner.rev.lock().unwrap();
        let recent = self
            .fixture
            .core
            .window_catalog(self.window)
            .and_then(|catalog| catalog.recent.clone())
            .unwrap_or_default();
        for rev in at + 1..=rev {
            self.delta(rev, CatalogChange::RecentChanged(recent.clone()));
        }
    }

    fn terminate(&mut self, rows: &[Uuid]) {
        let window = self.window;
        self.fixture
            .core
            .sidebar_action(window, SidebarAction::CloseSessions(rows.to_vec()));
        self.settle_actions();
    }

    fn palette_facts(&self) -> PaletteFacts {
        self.fixture.core.palette_context(self.window).facts
    }

    fn failures(&mut self) -> Vec<String> {
        self.fixture
            .core
            .take_notifications()
            .into_iter()
            .filter_map(|effect| match effect {
                NotificationEffect::App { body, .. } => Some(body),
                _ => None,
            })
            .collect()
    }
}

#[test]
fn terminate_keeps_the_close_undoable_as_one_record_on_a_server_that_keeps_a_list() {
    let (a, b) = (session("a"), session("b"));
    let mut remote = Remote::keeping(vec![a.clone(), b.clone()], Some(Vec::new()));

    remote.terminate(&[a.id()]);
    remote.terminate(&[a.id(), b.id()]);

    let (a, b) = (wire(a.id()), wire(b.id()));
    let sent = remote.runner.operations();
    assert_eq!(sent.len(), 2, "{sent:?}");
    assert!(
        sent[0].contains(&format!("session close --target {a} --undoable")),
        "{sent:?}"
    );
    assert!(
        sent[1].contains(&format!("session close --target {a} --target {b} --undoable")),
        "{sent:?}"
    );
}

#[test]
fn terminate_is_final_on_a_server_with_no_list_or_with_the_grace_turned_off() {
    let a = session("a");
    let mut none = Remote::keeping(vec![a.clone()], None);
    none.terminate(&[a.id()]);
    let mut off = Remote::keeping(vec![a.clone()], Some(Vec::new()));
    off.fixture
        .core
        .update_settings(|settings| settings.close_grace_undo_enabled = Some(false));
    off.terminate(&[a.id()]);

    for remote in [&none, &off] {
        let sent = remote.runner.operations();
        assert_eq!(sent.len(), 1, "{sent:?}");
        assert!(!sent[0].contains("--undoable"), "{sent:?}");
    }
    assert!(!none.palette_facts().contains(PaletteFacts::HAS_PENDING_CLOSE));
}

#[test]
fn the_close_question_says_terminate_can_be_undone_where_it_can() {
    let a = session("a");
    let question = |remote: &Remote| {
        let close = remote.fixture.core.remote_session_close(remote.window, &[a.id()]);
        let Some((_, RemoteClose::Ask(question))) = close else {
            panic!("a live row asks: {close:?}");
        };
        question.body
    };
    let keeping = Remote::keeping(vec![a.clone()], Some(Vec::new()));
    let none = Remote::keeping(vec![a.clone()], None);

    assert!(
        question(&keeping).ends_with(
            "Terminate ends it on box for every Mac showing it; Reopen Closed Item brings it back for a few seconds."
        ),
        "{}",
        question(&keeping)
    );
    assert!(question(&none).ends_with("with no undo."), "{}", question(&none));
    let facts = RemoteWindowFacts {
        can_terminate_workspace: true,
        ..keeping.fixture.core.remote_window_facts(keeping.window).unwrap()
    };
    assert!(facts.workspace_close(Some("w")).body.ends_with("with no undo."));
}

#[test]
fn undo_sends_the_newest_undoable_close_back_to_the_server_once() {
    let (a, b) = (session("a"), session("b"));
    let mut remote = Remote::keeping(vec![a.clone(), b.clone()], Some(Vec::new()));
    remote.terminate(&[a.id()]);
    remote.terminate(&[b.id()]);
    assert!(remote.palette_facts().contains(PaletteFacts::HAS_PENDING_CLOSE));

    for _ in 0..3 {
        remote.builtin(BuiltinAction::UndoClose);
        remote.catch_up();
    }

    let undos: Vec<String> = remote
        .runner
        .operations()
        .into_iter()
        .filter(|line| line.contains("session undo"))
        .collect();
    assert_eq!(undos.len(), 2, "{undos:?}");
    assert!(undos[0].contains("session undo --target U2"), "{undos:?}");
    assert!(undos[1].contains("session undo --target U1"), "{undos:?}");
    assert!(!remote.palette_facts().contains(PaletteFacts::HAS_PENDING_CLOSE));
}

#[test]
fn undo_with_no_close_of_this_machine_sends_nothing_and_leaves_the_local_windows_alone() {
    let mut remote = Remote::keeping(vec![session("a")], Some(Vec::new()));
    let local = remote.fixture.window;
    let (gone, sessions) = remote.fixture.add_workspace("gone", 1);
    let store = remote.fixture.core.library_mut().store_mut(local).unwrap();
    assert!(store.soft_remove_workspace(gone));
    let _ = remote.fixture.core.commit();

    remote.builtin(BuiltinAction::UndoClose);

    assert!(remote.runner.operations().is_empty());
    let store = remote.fixture.core.library().store(local).unwrap();
    assert!(store.session(sessions[0]).is_none(), "the local grace stays its own");
}

#[test]
fn open_recent_and_reopen_read_and_send_to_the_servers_list() {
    let (session_item, workspace_item) = (item("session", "build"), item("workspace", "infra"));
    let mut remote = Remote::keeping(
        vec![session("a")],
        Some(vec![session_item.clone(), workspace_item.clone()]),
    );
    let window = remote.window;

    let entries = remote.fixture.core.recent_entries(window);
    assert_eq!(entries.sessions.len(), 1);
    assert_eq!(entries.sessions[0].title, "build - w");
    assert_eq!(entries.workspaces[0].title, "infra - w");
    assert!(remote.palette_facts().contains(PaletteFacts::HAS_RECENT_CLOSED));

    let chosen = entries.workspaces[0].id;
    remote
        .fixture
        .core
        .perform_menu_list(window, MenuListAction::OpenRecent(chosen));
    remote.settle_actions();
    remote.catch_up();
    remote.builtin(BuiltinAction::ReopenRecent);

    let sent = remote.runner.operations();
    let failures = remote.failures();
    assert_eq!(sent.len(), 2, "{sent:?} {failures:?}");
    assert!(sent[0].ends_with(&format!("-- {}", workspace_item.id)), "{sent:?}");
    assert!(sent[1].contains("recent open --op-id"), "{sent:?}");
}

#[test]
fn a_server_window_shows_an_empty_list_while_it_cannot_ask_and_this_machines_with_none() {
    let mut remote = Remote::keeping(vec![session("a")], Some(vec![item("session", "build")]));
    let (window, local) = (remote.window, remote.fixture.window);
    assert_eq!(
        remote.fixture.core.server_recent_items(window).map(|items| items.len()),
        Some(1)
    );
    assert_eq!(remote.fixture.core.server_recent_items(local), None);

    let link = remote.link();
    remote.close(&link, "gone");
    assert_eq!(remote.fixture.core.server_recent_items(window), Some(Vec::new()));
    assert!(!remote.palette_facts().contains(PaletteFacts::HAS_RECENT_CLOSED));

    let none = Remote::keeping(vec![session("a")], None);
    assert_eq!(none.fixture.core.server_recent_items(none.window), None);
    let fresh = Remote::opened(&server_version());
    assert_eq!(fresh.fixture.core.server_recent_items(fresh.window), Some(Vec::new()));
}

#[test]
fn a_changed_list_reaches_the_menu_by_its_delta() {
    let mut remote = Remote::keeping(vec![session("a")], Some(Vec::new()));
    assert!(remote.fixture.core.recent_entries(remote.window).is_empty());

    remote.delta(1, CatalogChange::RecentChanged(vec![item("session", "build")]));

    assert_eq!(remote.fixture.core.recent_entries(remote.window).sessions.len(), 1);
}

#[test]
fn clear_menu_empties_the_servers_list_and_a_refusal_shows_under_its_name() {
    let mut remote = Remote::keeping(vec![session("a")], Some(vec![item("session", "build")]));
    let window = remote.window;

    remote
        .fixture
        .core
        .perform_menu_list(window, MenuListAction::ClearRecent);
    remote.settle_actions();
    assert!(remote.failures().is_empty());

    *remote.runner.recent_reply.lock().unwrap() = json!({"ok": false, "error": "not now"});
    remote
        .fixture
        .core
        .perform_menu_list(window, MenuListAction::ClearRecent);
    remote.settle_actions();

    let cleared: Vec<String> = remote
        .runner
        .lines()
        .into_iter()
        .filter(|line| line.contains("recent clear"))
        .collect();
    assert_eq!(cleared.len(), 2, "{cleared:?}");
    assert!(cleared.iter().all(|line| !line.contains("--op-id")), "{cleared:?}");
    assert_eq!(remote.failures(), ["Clear Menu (not now)"]);
}

#[test]
fn recent_and_undo_naming_a_server_window_go_to_its_server() {
    let mut remote = Remote::keeping(vec![session("a")], Some(Vec::new()));
    let window = wire(remote.window);
    let on_window = |a: &mut Args| a.window = Some(window.clone());
    *remote.runner.recent_reply.lock().unwrap() = json!({"ok": true, "result": {"recent": [item("session", "x")]}});

    let listed = remote
        .fixture
        .send(Command::Recent(RecentCmd::List), None, args(on_window));
    assert!(listed.ok, "{listed:?}");
    assert_eq!(listed.result.unwrap()["recent"][0]["title"], json!("x"));
    let cleared = remote
        .fixture
        .send(Command::Recent(RecentCmd::Clear), None, args(on_window));
    assert!(cleared.ok, "{cleared:?}");
    let opened = remote
        .fixture
        .send(Command::Recent(RecentCmd::Open), Some("R1"), args(on_window));
    assert!(opened.ok, "{opened:?}");
    let undone = remote
        .fixture
        .send(Command::Session(SessionCmd::Undo), Some("U9"), args(on_window));
    assert!(undone.ok, "{undone:?}");
    let blank = remote
        .fixture
        .send(Command::Session(SessionCmd::Undo), Some("  "), args(on_window));
    assert_eq!(
        blank.error.as_deref(),
        Some("session.undo requires --target with the undo id a close answered")
    );

    let sent = remote.runner.operations();
    assert_eq!(sent.len(), 2, "{sent:?}");
    assert!(sent[0].contains("recent open --op-id"), "{sent:?}");
    assert!(sent[0].ends_with("-- R1"), "{sent:?}");
    assert!(sent[1].contains("session undo --target U9"), "{sent:?}");
    let plain: Vec<String> = remote
        .runner
        .lines()
        .into_iter()
        .filter(|line| line.contains(" recent ") && !line.contains("--op-id"))
        .collect();
    assert_eq!(plain.len(), 2, "{plain:?}");
}

#[test]
fn a_bare_reopen_with_a_server_window_frontmost_is_refused_and_lists_stay_this_machines() {
    let mut remote = Remote::keeping(vec![session("a")], Some(Vec::new()));
    assert_eq!(remote.fixture.core.library().active_window_id(), Some(remote.window));

    let bare = remote
        .fixture
        .send(Command::Recent(RecentCmd::Open), None, Args::default());
    let listed = remote
        .fixture
        .send(Command::Recent(RecentCmd::List), None, Args::default());

    assert_eq!(
        bare.error.as_deref(),
        Some("recent.open is not available in a remote window")
    );
    assert!(listed.ok, "{listed:?}");
    assert!(remote.runner.operations().is_empty());
    assert!(
        remote.runner.lines().iter().all(|line| !line.contains(" recent ")),
        "nothing reaches the server"
    );
}
