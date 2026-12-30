//! A remote window's own menu items and close (upstream's `AppActions+RemoteCatalogTests`, `openRemoteWindow` and
//! `PaletteContext`'s remote facts): File ▸ Open Remote Window…, File ▸ Detached Sessions…, and the Detach / Terminate /
//! Cancel question a close asks.

use ngterm_proto::{ControlPickOutcome, ControlPickResult};

use super::*;
use crate::app_actions::{ActionEffect, FrontendAction};
use crate::commands::notify::NotificationEffect;
use crate::modal::PendingPick;
use crate::palette_catalog::PaletteFacts;
use crate::remote::catalog::{RemoteClose, RemoteCloseAsk, RemoteCloseQuestion, RemoteWindowFacts};

const W: Uuid = Uuid::from_u128(0x2222_0000_0000_4000_8000_0000_0000_0001);
const OTHER: Uuid = Uuid::from_u128(0x2222_0000_0000_4000_8000_0000_0000_0002);

impl Remote {
    /// A connected remote window of `box` showing `sessions` in workspace `W` and `other` in workspace `OTHER`.
    fn mirroring(sessions: Vec<frames::CatalogSession>, other: Vec<frames::CatalogSession>) -> Self {
        let mut remote = Self::opened(&server_version());
        let mut workspaces = vec![workspace(W, "w", sessions)];
        if !other.is_empty() {
            workspaces.push(workspace(OTHER, "other", other));
        }
        remote.snapshot(snapshot(workspaces));
        remote
    }

    fn sidebar(&mut self, action: SidebarAction) -> bool {
        let window = self.window;
        let done = self.fixture.core.sidebar_action(window, action);
        self.fixture.core.commit();
        done
    }

    fn pending_pick(&self, window: Uuid) -> Option<PendingPick> {
        self.fixture
            .core
            .modal_slot(window)
            .and_then(|slot| slot.pending().cloned())
    }

    fn choose(&mut self, window: Uuid, pick: &PendingPick, index: usize) {
        self.fixture
            .core
            .resolve_pick(window, &pick.id, pick.picked(index).unwrap());
        self.tick();
    }

    fn tick(&mut self) {
        for _ in 0..5 {
            self.fixture.core.remote_tick(Instant::now());
            self.fixture.core.commit();
        }
    }

    /// Ticks until Open Remote Window's ask of its host answered.
    fn answered(&mut self) {
        for _ in 0..1000 {
            self.tick();
            if self.fixture.core.remote.viewer.origin_opens.is_empty() {
                return;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        panic!("the host never answered");
    }

    fn banners(&mut self) -> Vec<String> {
        self.fixture
            .core
            .take_notifications()
            .into_iter()
            .filter_map(|effect| match effect {
                NotificationEffect::App { title, body, .. } => Some(format!("{title}|{body}")),
                _ => None,
            })
            .collect()
    }

    fn facts(&self) -> RemoteWindowFacts {
        self.fixture
            .core
            .remote_window_facts(self.window)
            .expect("a remote window")
    }
}

fn inert_ended(name: &str) -> frames::CatalogSession {
    let mut row = session(name);
    row.fields.lifecycle = Lifecycle::Ended;
    row.panes.clear();
    row
}

/// A viewer with no window open on a server yet, whose `remotes.conf` holds `remotes`.
fn viewer(remotes: &str) -> (Remote, tempfile::TempDir) {
    let config = tempfile::tempdir().unwrap();
    std::fs::write(config.path().join("remotes.conf"), remotes).unwrap();
    let mut remote = Remote::new(&server_version());
    let directory = config.path().to_string_lossy().into_owned();
    remote
        .fixture
        .core
        .update_settings(|settings| settings.config_directory = Some(directory));
    remote.fixture.core.repoint_remotes();
    remote.fixture.core.refresh_remotes(false);
    (remote, config)
}

fn remote_hosts(remote: &Remote) -> Vec<String> {
    let library = remote.fixture.core.library();
    library
        .windows()
        .iter()
        .filter_map(|window| library.remote_source(window.id).map(|source| source.host.clone()))
        .collect()
}

/// `remotes.conf` is this machine's, whatever window is in front.
#[test]
fn remote_list_in_front_of_a_remote_window_answers_this_machines_file() {
    let (mut remote, _config) = viewer("box Server\n");
    let local = remote.fixture.window;
    remote.fixture.core.open_remote_window_menu(local);
    remote.answered();
    let frontmost = remote.fixture.core.library().active_window_id().unwrap();
    assert!(remote.fixture.core.library().is_remote_window(frontmost));
    let list = Command::Remote(ngterm_proto::command::RemoteCmd::List);
    let response = remote.fixture.send(list, None, Args::default());
    assert_eq!(
        response.result.unwrap()["remotes"]["entries"],
        serde_json::json!([{"destination": "box", "label": "Server"}])
    );
}

// MARK: - File ▸ Open Remote Window…

#[test]
fn the_only_remote_opens_its_window_without_asking() {
    let (mut remote, _config) = viewer("box\n");
    let local = remote.fixture.window;

    remote.fixture.core.open_remote_window_menu(local);

    assert!(remote.pending_pick(local).is_none());
    remote.answered();
    assert_eq!(remote_hosts(&remote), ["box"]);
    let frontmost = remote.fixture.core.library().active_window_id().unwrap();
    assert!(remote.fixture.core.library().is_remote_window(frontmost));
}

#[test]
fn several_remotes_are_offered_and_the_picked_one_gets_a_window() {
    let (mut remote, _config) = viewer("studio Mac Studio\nbox\n");
    let local = remote.fixture.window;

    remote.fixture.core.open_remote_window_menu(local);
    let pick = remote.pending_pick(local).expect("the server picker opens");
    assert_eq!(pick.prompt.as_deref(), Some("Open a window for which host?"));
    assert_eq!(pick.items[0].label, "Mac Studio");
    assert_eq!(pick.items[0].subtitle.as_deref(), Some("studio"));
    assert_eq!(pick.items[1].subtitle, None);
    assert!(remote_hosts(&remote).is_empty(), "nothing opens before the pick");
    remote.choose(local, &pick, 0);
    remote.answered();

    assert_eq!(remote_hosts(&remote), ["studio"]);
    assert!(remote.fixture.core.remote_wake().is_some(), "the window connects");
}

#[test]
fn a_cancelled_server_picker_opens_nothing_and_no_remotes_offers_nothing() {
    let (mut remote, _config) = viewer("studio\nbox\n");
    let local = remote.fixture.window;
    remote.fixture.core.open_remote_window_menu(local);
    let pick = remote.pending_pick(local).unwrap();
    remote.fixture.core.resolve_pick(
        local,
        &pick.id,
        ControlPickResult::outcome(ControlPickOutcome::Cancelled),
    );
    remote.tick();
    assert!(remote_hosts(&remote).is_empty());

    let (mut none, _empty) = viewer("");
    let window = none.fixture.window;
    none.fixture.core.open_remote_window_menu(window);
    assert!(none.pending_pick(window).is_none());
    assert!(remote_hosts(&none).is_empty());
}

#[test]
fn open_remote_window_is_a_keyless_menu_action_needing_a_remote() {
    let (mut remote, _config) = viewer("box\n");
    let local = remote.fixture.window;
    let origin = ActionOrigin {
        window: local,
        quick: false,
    };
    assert_eq!(
        remote
            .fixture
            .core
            .perform_builtin(origin, BuiltinAction::OpenRemoteWindow),
        ActionEffect::Done
    );
    remote.answered();
    assert_eq!(remote_hosts(&remote), ["box"]);
    let (none, _empty) = viewer("");
    let context = none.fixture.core.palette_context(none.fixture.window);
    assert!(!PaletteCommand::OpenRemoteWindow.is_enabled(&context));
}

// MARK: - File ▸ Detached Sessions…

#[test]
fn detached_sessions_lists_workspaces_live_and_ended_rows() {
    let (a, gone) = (session("a"), inert_ended("gone"));
    let mut remote = Remote::mirroring(vec![a.clone(), gone.clone(), session("b")], vec![session("o")]);
    let window = remote.window;
    assert!(remote.sidebar(SidebarAction::DetachSessions(vec![a.id(), gone.id()])));
    assert!(remote.sidebar(SidebarAction::DetachWorkspace(OTHER)));

    remote.fixture.core.open_detached_sessions(window);

    let pick = remote.pending_pick(window).expect("the picker opens");
    assert_eq!(pick.prompt.as_deref(), Some("Reattach which?"));
    let rows: Vec<(String, Option<String>)> = pick
        .items
        .iter()
        .map(|item| (item.label.clone(), item.subtitle.clone()))
        .collect();
    assert_eq!(
        rows,
        [
            ("a".to_owned(), None),
            ("gone".to_owned(), Some("Ended".to_owned())),
            ("other".to_owned(), Some("Workspace".to_owned())),
        ]
    );
    assert_eq!(pick.items[0].id, wire(a.id()));
}

#[test]
fn picking_a_live_row_or_a_workspace_shows_it_again_and_sends_nothing() {
    let a = session("a");
    let mut remote = Remote::mirroring(vec![a.clone(), session("b")], vec![session("o")]);
    let window = remote.window;
    remote.sidebar(SidebarAction::DetachSessions(vec![a.id()]));
    remote.sidebar(SidebarAction::DetachWorkspace(OTHER));

    remote.fixture.core.open_detached_sessions(window);
    let pick = remote.pending_pick(window).unwrap();
    remote.choose(window, &pick, 0);
    remote.fixture.core.open_detached_sessions(window);
    let pick = remote.pending_pick(window).unwrap();
    remote.choose(window, &pick, 0);

    assert!(remote.rows().contains(&a.id()));
    assert!(remote.store().workspace(OTHER).is_some());
    assert!(remote.fixture.core.detached_items(window).is_empty());
    assert!(remote.runner.operations().is_empty());
}

#[test]
fn picking_an_ended_row_removes_its_record_on_the_server() {
    let gone = inert_ended("gone");
    let mut remote = Remote::mirroring(vec![gone.clone(), session("b")], vec![]);
    let window = remote.window;
    remote.sidebar(SidebarAction::DetachSessions(vec![gone.id()]));

    remote.fixture.core.open_detached_sessions(window);
    let pick = remote.pending_pick(window).unwrap();
    remote.choose(window, &pick, 0);
    remote.settle_actions();

    let operations = remote.runner.operations();
    assert_eq!(operations.len(), 1, "{operations:?}");
    assert!(
        operations[0].contains(&format!("session close --target {}", wire(gone.id()))),
        "{operations:?}"
    );
}

#[test]
fn an_ended_row_picked_while_disconnected_or_gone_meanwhile_says_why() {
    let (gone, a) = (inert_ended("gone"), session("a"));
    let mut remote = Remote::mirroring(vec![gone.clone(), a.clone(), session("b")], vec![]);
    let window = remote.window;
    remote.sidebar(SidebarAction::DetachSessions(vec![gone.id(), a.id()]));
    remote.fixture.core.open_detached_sessions(window);
    let first = remote.pending_pick(window).unwrap();
    let link = remote.link();
    remote.close(&link, "gone");
    remote.choose(window, &first, 0);
    assert_eq!(
        remote.banners(),
        ["Command failed|Detached Sessions (box is not connected)"]
    );

    remote.fixture.core.open_detached_sessions(window);
    let second = remote.pending_pick(window).unwrap();
    assert!(remote.sidebar_reattach(a.id()));
    remote.choose(window, &second, 1);
    assert_eq!(
        remote.banners(),
        ["Command failed|Detached Sessions (a is no longer detached)"]
    );
    assert!(remote.runner.operations().is_empty());
}

/// An ended row whose scratch still runs: its close reaches live work.
fn ended_with_scratch(name: &str) -> frames::CatalogSession {
    let mut row = inert_ended(name);
    row.fields.scratch = Some(CatalogScratch {
        pane: pane(),
        shown: false,
    });
    row
}

#[test]
fn picking_an_ended_row_with_a_running_scratch_asks_detach_or_terminate() {
    let kept = ended_with_scratch("kept");
    let mut remote = Remote::mirroring(vec![kept.clone(), session("b")], vec![]);
    let window = remote.window;
    remote.sidebar(SidebarAction::DetachSessions(vec![kept.id()]));
    remote.fixture.core.take_frontend_actions();

    remote.fixture.core.open_detached_sessions(window);
    let pick = remote.pending_pick(window).unwrap();
    remote.choose(window, &pick, 0);

    assert_eq!(
        remote.fixture.core.take_frontend_actions(),
        [FrontendAction::AskRemoteClose(Box::new(RemoteCloseAsk {
            window,
            question: RemoteCloseQuestion {
                heading: "Close “kept” on box?".to_owned(),
                body: format!("{DETACH}Terminate ends it on box for every machine showing it, with no undo."),
                terminate_blocked: false,
            },
            detach: SidebarAction::DetachSessions(vec![kept.id()]),
            terminate: SidebarAction::CloseSessions(vec![kept.id()]),
        }))]
    );
    assert!(remote.banners().is_empty());
    assert!(remote.runner.operations().is_empty());
}

#[test]
fn detached_sessions_needs_something_detached_in_a_remote_window() {
    let a = session("a");
    let mut remote = Remote::mirroring(vec![a.clone(), session("b")], vec![]);
    let window = remote.window;
    let enabled = |remote: &Remote| {
        PaletteCommand::DetachedSessions.is_enabled(&remote.fixture.core.palette_context(remote.window))
    };
    assert!(!enabled(&remote));
    remote.fixture.core.open_detached_sessions(window);
    assert!(remote.pending_pick(window).is_none(), "nothing to list asks nothing");

    remote.sidebar(SidebarAction::DetachSessions(vec![a.id()]));
    assert!(enabled(&remote));
    let local = remote.fixture.window;
    remote.fixture.core.open_detached_sessions(local);
    assert!(
        remote.pending_pick(local).is_none(),
        "a local window has no detached rows"
    );
}

// MARK: - the palette's remote facts

#[test]
fn the_palette_context_says_remote_connected_and_detached() {
    let a = session("a");
    let mut remote = Remote::mirroring(vec![a.clone()], vec![]);
    let facts = |remote: &Remote| remote.fixture.core.palette_context(remote.window).facts;
    assert!(facts(&remote).contains(PaletteFacts::REMOTE_WINDOW | PaletteFacts::REMOTE_CONNECTED));
    assert!(
        facts(&remote).contains(PaletteFacts::CAN_REMOVE_WORKSPACE),
        "its only workspace detaches"
    );
    assert!(!facts(&remote).contains(PaletteFacts::REMOTE_HAS_DETACHED));
    let local = remote.fixture.core.palette_context(remote.fixture.window).facts;
    assert!(!local.intersects(PaletteFacts::REMOTE_WINDOW | PaletteFacts::REMOTE_CONNECTED));

    remote.sidebar(SidebarAction::DetachSessions(vec![a.id()]));
    let link = remote.link();
    remote.close(&link, "gone");

    assert!(facts(&remote).contains(PaletteFacts::REMOTE_HAS_DETACHED));
    assert!(!facts(&remote).contains(PaletteFacts::REMOTE_CONNECTED));
    assert!(!PaletteCommand::NewSession.is_enabled(&remote.fixture.core.palette_context(remote.window)));
}

// MARK: - closing

#[test]
fn close_session_in_a_remote_window_asks_through_the_core_and_sends_nothing() {
    let a = session("a");
    let mut remote = Remote::mirroring(vec![a.clone(), session("b")], vec![]);
    let window = remote.window;
    remote
        .fixture
        .core
        .library_mut()
        .store_mut(window)
        .unwrap()
        .select_session(Some(a.id()));
    remote
        .fixture
        .core
        .update_settings(|s| s.confirm_close_session = Some(true));
    let origin = ActionOrigin { window, quick: false };

    let effect = remote.fixture.core.perform_builtin(origin, BuiltinAction::CloseSession);

    assert_eq!(effect, ActionEffect::Done);
    let asked = remote.fixture.core.take_frontend_actions();
    let [FrontendAction::AskRemoteClose(ask)] = asked.as_slice() else {
        panic!("a live row asks: {asked:?}");
    };
    assert_eq!(ask.detach, SidebarAction::DetachSessions(vec![a.id()]));
    assert!(remote.runner.operations().is_empty());
}

#[test]
fn detach_hides_rows_and_workspaces_only_in_a_remote_window() {
    let (a, b) = (session("a"), session("b"));
    let mut remote = Remote::mirroring(vec![a.clone(), b.clone()], vec![session("o")]);

    assert!(remote.sidebar(SidebarAction::DetachSessions(vec![a.id()])));
    assert!(remote.sidebar(SidebarAction::DetachWorkspace(OTHER)));

    assert_eq!(remote.rows(), vec![b.id()]);
    assert!(remote.store().workspace(OTHER).is_none());
    assert!(remote.runner.operations().is_empty());
    let local = remote.fixture.window;
    let row = remote.fixture.sessions[0];
    assert!(
        !remote
            .fixture
            .core
            .sidebar_action(local, SidebarAction::DetachSessions(vec![row]))
    );
    let workspace = remote.fixture.workspace;
    assert!(
        !remote
            .fixture
            .core
            .sidebar_action(local, SidebarAction::DetachWorkspace(workspace))
    );
    assert!(!remote.sidebar(SidebarAction::DetachSessions(Vec::new())));
}

#[test]
fn the_facts_name_the_host_and_the_connection() {
    let mut remote = Remote::mirroring(vec![session("a")], vec![session("o")]);

    let facts = remote.facts();
    assert_eq!(facts.host, "box");
    assert!(facts.connected && facts.can_terminate_workspace);
    assert_eq!(remote.fixture.core.remote_window_facts(remote.fixture.window), None);

    let link = remote.link();
    remote.close(&link, "gone");
    assert!(!remote.facts().connected);
}

fn facts(connected: bool) -> RemoteWindowFacts {
    RemoteWindowFacts {
        host: "box".to_owned(),
        connected,
        can_terminate_workspace: true,
        ..RemoteWindowFacts::default()
    }
}

const DETACH: &str =
    "Detach hides it on this machine and leaves it running on box; File > Detached Sessions brings it back. ";

#[test]
fn an_inert_ended_close_goes_at_once_and_a_live_one_asks() {
    let (live, ended) = (Uuid::new_v4(), Uuid::new_v4());
    assert_eq!(
        facts(true).session_close(&[ended], false, Some("e"), false),
        RemoteClose::Now
    );
    assert_eq!(
        facts(true).session_close(&[live], true, Some("work"), false),
        RemoteClose::Ask(RemoteCloseQuestion {
            heading: "Close “work” on box?".to_owned(),
            body: format!("{DETACH}Terminate ends it on box for every machine showing it, with no undo."),
            terminate_blocked: false,
        })
    );
    let RemoteClose::Ask(both) = facts(true).session_close(&[live, ended], true, None, false) else {
        panic!("a live row asks");
    };
    assert_eq!(both.heading, "Close 2 sessions on box?");
    let RemoteClose::Ask(unnamed) = facts(true).session_close(&[live], true, None, false) else {
        panic!("a live row asks");
    };
    assert_eq!(unnamed.heading, "Close “the session” on box?");
}

#[test]
fn a_disconnected_close_always_asks_and_blocks_terminate() {
    let ended = Uuid::new_v4();
    assert_eq!(
        facts(false).session_close(&[ended], false, Some("e"), false),
        RemoteClose::Ask(RemoteCloseQuestion {
            heading: "Close “e” on box?".to_owned(),
            body: format!("{DETACH}Terminate needs a connection to box."),
            terminate_blocked: true,
        })
    );
}

#[test]
fn a_workspace_close_asks_and_its_only_one_cannot_be_terminated() {
    assert_eq!(
        facts(true).workspace_close(Some("w")),
        RemoteCloseQuestion {
            heading: "Close “w” on box?".to_owned(),
            body: format!("{DETACH}Terminate ends it on box for every machine showing it, with no undo."),
            terminate_blocked: false,
        }
    );
    let only = RemoteWindowFacts {
        can_terminate_workspace: false,
        ..facts(true)
    };
    let question = only.workspace_close(None);
    assert_eq!(question.heading, "Close the workspace on box?");
    assert!(question.terminate_blocked);
    assert!(
        question
            .body
            .ends_with("box keeps at least one workspace, so its only one cannot be terminated.")
    );
    let offline = facts(false).workspace_close(Some("w"));
    assert!(offline.terminate_blocked && offline.body.ends_with("Terminate needs a connection to box."));
}

#[test]
fn a_remote_close_leaves_a_companion_to_its_parent_and_asks_only_for_live_work() {
    let (parent, gone) = (session("parent"), inert_ended("gone"));
    let mut companion = session("companion");
    companion.fields.parent = Some(parent.id());
    let remote = Remote::mirroring(vec![parent.clone(), companion.clone(), gone.clone()], vec![]);
    let window = remote.window;

    let (roots, close) = remote
        .fixture
        .core
        .remote_session_close(window, &[companion.id(), parent.id()])
        .expect("a remote window's rows");
    assert_eq!(roots, [parent.id()]);
    let RemoteClose::Ask(question) = close else {
        panic!("a live row asks");
    };
    assert_eq!(question.heading, "Close “parent” on box?");
    assert_eq!(
        remote.fixture.core.remote_session_close(window, &[gone.id()]),
        Some((vec![gone.id()], RemoteClose::Now))
    );
    let local = remote.fixture.window;
    let row = remote.fixture.sessions[0];
    assert_eq!(remote.fixture.core.remote_session_close(local, &[row]), None);
    assert_eq!(remote.fixture.core.remote_session_close(window, &[]), None);
}

#[test]
fn closing_remote_rows_asks_the_frontend_or_closes_inert_ones_at_once() {
    let (a, gone) = (session("a"), inert_ended("gone"));
    let mut remote = Remote::mirroring(vec![a.clone(), gone.clone(), session("b")], vec![]);
    let window = remote.window;

    assert!(remote.fixture.core.close_remote_sessions(window, &[a.id()]));
    let asked = remote.fixture.core.take_frontend_actions();
    let [FrontendAction::AskRemoteClose(ask)] = asked.as_slice() else {
        panic!("a live row asks: {asked:?}");
    };
    assert_eq!(ask.window, window);
    assert_eq!(ask.detach, SidebarAction::DetachSessions(vec![a.id()]));
    assert_eq!(ask.terminate, SidebarAction::CloseSessions(vec![a.id()]));
    assert!(remote.runner.operations().is_empty());

    assert!(remote.fixture.core.close_remote_sessions(window, &[gone.id()]));
    remote.settle_actions();
    assert!(remote.fixture.core.take_frontend_actions().is_empty());
    let operations = remote.runner.operations();
    assert_eq!(operations.len(), 1, "{operations:?}");
    assert!(
        operations[0].contains(&format!("session close --target {}", wire(gone.id()))),
        "{operations:?}"
    );
}

impl Remote {
    /// Reattaches `id` as the control command does, behind an open picker.
    fn sidebar_reattach(&mut self, id: Uuid) -> bool {
        let window = self.window;
        self.fixture.core.reattach_session(window, id).is_ok()
    }
}

#[test]
fn the_unknown_outcome_line_counts_its_actions() {
    use crate::remote::catalog::strip::unknown_outcome_notice;
    assert_eq!(unknown_outcome_notice(0, "box"), None);
    assert_eq!(
        unknown_outcome_notice(1, "box").as_deref(),
        Some("1 action on box with an unknown outcome")
    );
    assert_eq!(
        unknown_outcome_notice(3, "box").as_deref(),
        Some("3 actions on box with an unknown outcome")
    );
}

#[test]
fn the_strip_counts_lost_replies_and_its_dismiss_clears_them() {
    let a = session("a");
    let mut remote = Remote::mirroring(vec![a.clone()], vec![]);
    let window = remote.window;
    assert_eq!(remote.fixture.core.remote_unknown_count(window), 0);
    remote.runner.lose.store(true, Ordering::SeqCst);
    let rename = remote.fixture.send(
        Command::Session(SessionCmd::Rename),
        Some(&wire(a.id())),
        args(|a| a.name = Some("renamed".to_owned())),
    );
    remote.settle_actions();
    assert!(!rename.ok);
    assert_eq!(remote.fixture.core.remote_unknown_count(window), 1);
    let strip = remote.fixture.core.remote_window_strip(window);
    assert_eq!(
        strip.unknown.as_deref(),
        Some("1 action on box with an unknown outcome")
    );
    assert_eq!(strip.connection, None, "the stream is still up");

    remote.fixture.core.dismiss_remote_unknown_outcomes(window);

    assert_eq!(remote.fixture.core.remote_unknown_count(window), 0);
    assert!(!remote.fixture.core.remote_window_strip(window).is_shown());
    assert_eq!(remote.window_node()["remote"].get("operations"), None);
    assert_eq!(remote.fixture.core.remote_unknown_count(remote.fixture.window), 0);
}
