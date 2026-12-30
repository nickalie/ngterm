//! A remote window's actions (upstream's `ControlServerRemoteActionsTests` and `AppActions+RemoteCatalogTests`): what
//! makes, changes or ends a row goes to the server with an operation id and changes nothing here until the catalog
//! says so; what would make a shell or a row on this machine is refused.

use super::*;
use crate::app_actions::ActionOrigin;
use crate::keymap::BuiltinAction;
use crate::model::CompanionPromotion;

impl Remote {
    /// A connected remote window showing `sessions` in one workspace, `w`.
    fn showing(w: Uuid, sessions: Vec<frames::CatalogSession>) -> Self {
        let mut remote = Self::opened(&server_version());
        remote.snapshot(snapshot(vec![workspace(w, "w", sessions)]));
        remote
    }

    /// Ticks until no ssh run of the window is out.
    pub(super) fn settle_actions(&mut self) {
        for _ in 0..2000 {
            self.fixture.core.remote_tick(Instant::now());
            self.fixture.core.commit();
            if !self.fixture.core.catalog_wake().0 {
                return;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        panic!("the window's actions never settled");
    }

    fn row_node(&mut self, id: Uuid) -> Value {
        let tree = self.tree();
        let sessions = tree["workspaces"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|workspace| workspace["sessions"].as_array().unwrap().clone())
            .collect::<Vec<Value>>();
        sessions
            .into_iter()
            .find(|node| node["id"] == json!(wire(id)))
            .expect("the row")
    }

    pub(super) fn store_mut(&mut self) -> &mut AppStore {
        self.fixture
            .core
            .library_mut()
            .store_mut(self.window)
            .expect("the remote window")
    }

    fn dismiss(&mut self) -> Response {
        let window = wire(self.window);
        self.fixture.send(
            Command::Window(WindowCmd::RemoteDismiss),
            Some(&window),
            Args::default(),
        )
    }
}

fn session_cmd(cmd: SessionCmd) -> Command {
    Command::Session(cmd)
}

#[test]
fn a_command_that_makes_a_local_shell_or_row_is_refused_and_sends_nothing() {
    let a = session("a");
    let mut remote = Remote::showing(Uuid::new_v4(), vec![a.clone()]);
    let before = remote.rows();
    let window = wire(remote.window);
    let row = wire(a.id());
    let cases = [
        (
            session_cmd(SessionCmd::CompanionConvert),
            Some(row.clone()),
            "session.companion.convert",
        ),
        (
            session_cmd(SessionCmd::CompanionDuplicate),
            Some(row),
            "session.companion.duplicate",
        ),
        (Command::Live(LiveCmd::Attach), None, "live.attach"),
        (Command::Live(LiveCmd::AttachGroup), None, "live.attach.group"),
    ];
    for (cmd, target, name) in cases {
        for scope in [None, Some(window.clone())] {
            let response = remote
                .fixture
                .send(cmd, target.as_deref(), args(|a| a.window.clone_from(&scope)));
            assert_eq!(
                response.error,
                Some(format!("{name} is not available in a remote window")),
                "{scope:?}"
            );
        }
    }
    assert_eq!(remote.rows(), before);
    assert!(remote.runner.operations().is_empty());
}

#[test]
fn split_rename_close_and_move_of_a_row_go_to_the_server_and_change_nothing_here() {
    let (a, b, w, other) = (
        session_with(Uuid::new_v4(), "a", vec![pane(), pane()]),
        session("b"),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    let mut remote = Remote::opened(&server_version());
    remote.snapshot(snapshot(vec![
        workspace(w, "w", vec![a.clone(), b.clone()]),
        workspace(other, "x", vec![]),
    ]));
    let name = remote.row(a.id()).display_name();
    let (row, b_row) = (wire(a.id()), wire(b.id()));
    let requests: Vec<(Command, Option<String>, Args)> = vec![
        (
            session_cmd(SessionCmd::Split),
            Some(row.clone()),
            args(|a| a.mode = Some("off".to_owned())),
        ),
        (
            session_cmd(SessionCmd::Rename),
            Some(row.clone()),
            args(|a| a.name = Some("-renamed".to_owned())),
        ),
        (
            session_cmd(SessionCmd::Move),
            Some(row.clone()),
            args(|a| a.workspace = Some(wire(other))),
        ),
        (
            session_cmd(SessionCmd::Close),
            None,
            args(|a| a.targets = Some(vec![b_row.clone()])),
        ),
    ];
    for (cmd, target, args) in requests {
        let response = remote.fixture.send(cmd, target.as_deref(), args);
        assert!(response.ok, "{cmd}: {response:?}");
    }
    let operations = remote.runner.operations();
    let expected = [
        format!("session split visibility off --target {row} --expect-panes"),
        format!("session rename --target {row} --op-id"),
        format!("session move --target {row} --op-id"),
        format!("session close --target {b_row} --op-id"),
    ];
    assert_eq!(operations.len(), expected.len(), "{operations:?}");
    for (line, expected) in operations.iter().zip(&expected) {
        assert!(line.contains(expected.as_str()), "{line} lacks {expected}");
        assert!(line.contains(" --epoch e1 --json"), "{line}");
    }
    assert!(operations[1].ends_with("--json -- -renamed"), "{}", operations[1]);
    assert!(
        operations[2].ends_with(&format!("--json -- {}", wire(other))),
        "{}",
        operations[2]
    );
    assert_eq!(remote.rows(), vec![a.id(), b.id()]);
    assert_eq!(remote.row(a.id()).display_name(), name);
    assert!(
        remote.row(a.id()).split.shown,
        "the split stays shown until the catalog hides it"
    );
    assert_eq!(remote.store().workspace(other).map(|w| w.sessions.len()), Some(0));
}

#[test]
fn workspace_commands_go_to_the_server() {
    let w = Uuid::new_v4();
    let mut remote = Remote::showing(w, vec![session("a")]);
    let target = wire(w);
    for (cmd, args) in [
        (WorkspaceCmd::New, args(|a| a.name = Some("dev".to_owned()))),
        (WorkspaceCmd::Rename, args(|a| a.name = Some("ops".to_owned()))),
        (WorkspaceCmd::Move, args(|a| a.to = Some("top".to_owned()))),
        (WorkspaceCmd::Delete, Args::default()),
    ] {
        let target = (cmd != WorkspaceCmd::New).then_some(target.as_str());
        let response = remote.fixture.send(Command::Workspace(cmd), target, args);
        assert!(response.ok, "{cmd:?}: {response:?}");
    }
    let operations = remote.runner.operations();
    assert!(operations[0].contains("workspace new --op-id"), "{}", operations[0]);
    assert!(operations[1].contains(&format!("workspace rename --target {target} --op-id")));
    assert!(operations[2].contains(&format!("workspace move --target {target} --to top --op-id")));
    assert!(operations[3].contains(&format!("workspace delete --target {target} --op-id")));
    assert_eq!(remote.store().workspaces().len(), 1);
}

#[test]
fn a_local_row_command_runs_here_and_sends_nothing() {
    let mut remote = Remote::showing(Uuid::new_v4(), vec![session("a")]);
    let local = wire(remote.fixture.window);
    let created = remote.fixture.send(
        session_cmd(SessionCmd::New),
        None,
        args(|a| a.window = Some(local.clone())),
    );
    let id = answered_id(&created).expect("a local session");
    let closed = remote
        .fixture
        .send(session_cmd(SessionCmd::Close), Some(&wire(id)), Args::default());
    assert!(closed.ok, "{closed:?}");
    assert!(remote.runner.operations().is_empty());
}

#[test]
fn session_new_in_a_background_remote_window_answers_the_servers_row_and_selects_it_when_it_arrives() {
    let (a, w) = (session("a"), Uuid::new_v4());
    let mut remote = Remote::showing(w, vec![a.clone()]);
    let local = remote.fixture.window;
    remote.fixture.core.take_frontmost(local);
    let created = session("new");
    *remote.runner.created.lock().unwrap() = Some(created.id());
    let window = wire(remote.window);
    let response = remote
        .fixture
        .send(session_cmd(SessionCmd::New), None, args(|a| a.window = Some(window)));
    assert_eq!(answered_id(&response), Some(created.id()), "{response:?}");
    assert!(remote.runner.operations()[0].contains(&format!("session new --workspace {}", wire(w))));
    assert_eq!(remote.store().selected_session_id(), Some(a.id()));
    remote.delta(
        1,
        CatalogChange::SessionAdded {
            session: created.clone(),
            workspace: w,
            index: 1,
        },
    );
    assert_eq!(remote.store().selected_session_id(), Some(created.id()));
    assert!(
        !remote.store().can_navigate_history(false),
        "a control request asked for the row"
    );
}

#[test]
fn a_created_row_is_not_selected_when_the_user_moved_during_the_send() {
    let (a, b, w) = (session("a"), session("b"), Uuid::new_v4());
    let mut remote = Remote::showing(w, vec![a.clone(), b.clone()]);
    let created = session("new");
    *remote.runner.created.lock().unwrap() = Some(created.id());
    let window = remote.window;
    remote.store_mut().select_session(Some(a.id()));
    assert!(
        remote
            .fixture
            .core
            .sidebar_action(window, SidebarAction::NewSessionInCurrent)
    );
    remote.store_mut().select_session(Some(b.id()));
    remote.settle_actions();
    remote.delta(
        1,
        CatalogChange::SessionAdded {
            session: created,
            workspace: w,
            index: 2,
        },
    );
    assert_eq!(remote.store().selected_session_id(), Some(b.id()));
}

#[test]
fn the_tree_reads_a_row_pending_until_the_server_reaches_its_receipt() {
    let (a, w) = (session("a"), Uuid::new_v4());
    let mut remote = Remote::showing(w, vec![a.clone()]);
    let rename = remote.fixture.send(
        session_cmd(SessionCmd::Rename),
        Some(&wire(a.id())),
        args(|a| a.name = Some("renamed".to_owned())),
    );
    assert!(rename.ok, "{rename:?}");
    let pending = remote.row_node(a.id());
    let operations = remote.tree()["remote"]["operations"].clone();
    let mut renamed = a.fields.clone();
    renamed.custom_name = Some("renamed".to_owned());
    remote.delta(1, CatalogChange::SessionChanged(renamed));
    let settled = remote.row_node(a.id());
    assert_eq!(pending["pending"], json!("pending"));
    assert_eq!(operations[0]["action"], json!("Rename Session"));
    assert_eq!(operations[0]["session"], json!(wire(a.id())));
    assert_eq!(operations[0]["state"], json!("pending"));
    assert_eq!(settled.get("pending"), None);
    assert_eq!(settled["name"], json!("renamed"));
    assert_eq!(remote.tree()["remote"].get("operations"), None);
}

#[test]
fn a_lost_reply_is_unknown_never_resent_and_dismissed_by_window_remote_dismiss() {
    let (a, w) = (session("a"), Uuid::new_v4());
    let mut remote = Remote::showing(w, vec![a.clone()]);
    remote.runner.lose.store(true, Ordering::SeqCst);
    let rename = remote.fixture.send(
        session_cmd(SessionCmd::Rename),
        Some(&wire(a.id())),
        args(|a| a.name = Some("renamed".to_owned())),
    );
    remote.settle_actions();
    assert_eq!(
        rename.error.as_deref(),
        Some("box did not answer Rename Session; its outcome is unknown until box can be asked")
    );
    assert_eq!(remote.row_node(a.id())["pending"], json!("unknown"));
    assert_eq!(
        remote.window_node()["remote"]["operations"][0]["state"],
        json!("unknown")
    );
    assert_eq!(remote.runner.operations().len(), 1, "the command is never sent again");
    let lookups = remote.runner.lookups();
    assert_eq!(lookups.len(), 1, "{lookups:?}");
    assert!(lookups[0].contains(" catalog op "), "{}", lookups[0]);
    let dismissed = remote.dismiss();
    assert_eq!(dismissed.result, Some(json!({"text": "1 dismissed"})));
    assert_eq!(remote.row_node(a.id()).get("pending"), None);
    assert_eq!(remote.tree()["remote"].get("operations"), None);
    assert_eq!(remote.dismiss().result, Some(json!({"text": "0 dismissed"})));
}

#[test]
fn window_remote_dismiss_refuses_a_local_window() {
    let mut remote = Remote::opened(&server_version());
    let local = wire(remote.fixture.window);
    let response = remote
        .fixture
        .send(Command::Window(WindowCmd::RemoteDismiss), Some(&local), Args::default());
    assert_eq!(
        response.error.as_deref(),
        Some("window.remote.dismiss acts only on a remote window")
    );
}

#[test]
fn while_disconnected_structural_commands_are_refused_and_nothing_is_queued() {
    let (a, w) = (session("a"), Uuid::new_v4());
    let mut remote = Remote::showing(w, vec![a.clone()]);
    let link = remote.link();
    remote.close(&link, "ssh exited");
    assert!(matches!(remote.state(), CatalogState::Disconnected(_)));
    let rename = remote.fixture.send(
        session_cmd(SessionCmd::Rename),
        Some(&wire(a.id())),
        args(|a| a.name = Some("renamed".to_owned())),
    );
    let window = remote.window;
    assert!(!remote.fixture.core.structural_actions_enabled(window));
    assert!(remote.fixture.core.structural_actions_enabled(remote.fixture.window));
    remote.fixture.core.sidebar_action(window, SidebarAction::NewWorkspace);
    assert_eq!(rename.error.as_deref(), Some("box is not connected"));
    assert!(remote.runner.operations().is_empty());
    assert_eq!(remote.tree()["remote"].get("operations"), None);
}

#[test]
fn a_new_session_in_a_window_that_never_connected_is_refused_as_not_connected() {
    let mut remote = Remote::opened(&server_version());
    let link = remote.link();
    remote.close(&link, "ssh exited");
    assert!(remote.store().workspaces().is_empty());
    let window = wire(remote.window);
    let mut refusal = |configure: fn(&mut Args)| {
        let mut args = args(configure);
        args.window = Some(window.clone());
        let response = remote.fixture.send(session_cmd(SessionCmd::New), None, args);
        response.error.expect("a refusal")
    };
    let placements: [fn(&mut Args); 5] = [
        |_| {},
        |a| a.tint = Some("red".to_owned()),
        |a| a.workspace = Some("w".to_owned()),
        |a| a.after = Some("a".to_owned()),
        |a| a.before = Some("a".to_owned()),
    ];
    for configure in placements {
        assert_eq!(refusal(configure), "box is not connected");
    }
    assert_eq!(
        refusal(|a| a.create_workspace = Some(true)),
        "--create-workspace requires --workspace-name"
    );
    assert!(remote.runner.operations().is_empty());
}

#[test]
fn a_new_session_in_a_connected_window_names_the_workspace_it_lacks() {
    let mut remote = Remote::opened(&server_version());
    remote.snapshot(snapshot(vec![]));
    assert_eq!(remote.state(), CatalogState::Connected);
    let window = wire(remote.window);
    let response = remote
        .fixture
        .send(session_cmd(SessionCmd::New), None, args(|a| a.window = Some(window)));
    assert_eq!(response.error.as_deref(), Some("no such workspace: active"));
    assert!(remote.runner.operations().is_empty());
}

#[test]
fn the_sidebar_sends_its_row_changes_to_the_server() {
    let (a, b, w, other) = (session("a"), session("b"), Uuid::new_v4(), Uuid::new_v4());
    let mut remote = Remote::opened(&server_version());
    remote.snapshot(snapshot(vec![
        workspace(w, "w", vec![a.clone(), b.clone()]),
        workspace(other, "x", vec![]),
    ]));
    let window = remote.window;
    let name = remote.row(a.id()).display_name();
    let actions = [
        SidebarAction::NewSessionInCurrent,
        SidebarAction::NewSession { workspace: other },
        SidebarAction::NewWorkspace,
        SidebarAction::NewCompanion(a.id()),
        SidebarAction::RenameSession {
            session: a.id(),
            name: "renamed".to_owned(),
        },
        SidebarAction::RenameWorkspace {
            workspace: w,
            name: " ops ".to_owned(),
        },
        SidebarAction::MoveSessions {
            sessions: vec![b.id()],
            workspace: other,
        },
        SidebarAction::DropSessions {
            sessions: vec![a.id()],
            workspace: w,
            destination: 1,
        },
        SidebarAction::DropWorkspace {
            workspace: other,
            destination: 0,
        },
        SidebarAction::CloseSessions(vec![b.id()]),
        SidebarAction::DeleteWorkspace(other),
    ];
    for action in actions {
        assert!(remote.fixture.core.sidebar_action(window, action.clone()), "{action:?}");
        remote.settle_actions();
    }
    let lines = remote.runner.operations();
    let (a_row, b_row, w_row, x_row) = (wire(a.id()), wire(b.id()), wire(w), wire(other));
    let expected = [
        format!("session new --workspace {w_row} --op-id"),
        format!("session new --workspace {x_row} --op-id"),
        "workspace new --op-id".to_owned(),
        format!("session new --parent {a_row} --op-id"),
        format!("session rename --target {a_row} --op-id"),
        format!("workspace rename --target {w_row} --op-id"),
        format!("session move --target {b_row} --op-id"),
        format!("session move --target {a_row} --after {b_row} --op-id"),
        format!("workspace move --target {x_row} --to top --op-id"),
        format!("session close --target {b_row} --op-id"),
        format!("workspace delete --target {x_row} --op-id"),
    ];
    assert_eq!(lines.len(), expected.len(), "{lines:#?}");
    for (line, expected) in lines.iter().zip(&expected) {
        assert!(line.contains(expected.as_str()), "{line} lacks {expected}");
    }
    assert!(lines[5].ends_with("--json -- ops"), "{}", lines[5]);
    assert_eq!(remote.rows(), vec![a.id(), b.id()]);
    assert_eq!(remote.row(a.id()).display_name(), name);
    assert_eq!(remote.store().workspaces().len(), 2);
}

#[test]
fn duplicate_is_a_fresh_server_shell_after_the_row_and_a_repeat_waits_for_the_first() {
    let (a, w) = (session("a"), Uuid::new_v4());
    let mut remote = Remote::showing(w, vec![a.clone()]);
    let window = remote.window;
    assert!(
        remote
            .fixture
            .core
            .sidebar_action(window, SidebarAction::Duplicate(a.id()))
    );
    remote.settle_actions();
    remote
        .fixture
        .core
        .sidebar_action(window, SidebarAction::Duplicate(a.id()));
    remote.settle_actions();
    let lines = remote.runner.operations();
    assert_eq!(lines.len(), 1, "{lines:?}");
    let expected = format!("session new --after {} --cwd=/home --op-id", wire(a.id()));
    assert!(lines[0].contains(&expected), "{}", lines[0]);
    assert_eq!(remote.rows(), vec![a.id()]);
}

#[test]
fn a_sidebar_gesture_that_makes_a_local_shell_sends_nothing() {
    let (a, w) = (session("a"), Uuid::new_v4());
    let mut remote = Remote::showing(w, vec![a.clone()]);
    let window = remote.window;
    for action in [
        SidebarAction::DuplicateAsCompanion(a.id()),
        SidebarAction::ConvertToCompanion(a.id()),
        SidebarAction::OpenDirectories {
            workspace: w,
            directories: vec!["/tmp".to_owned()],
        },
        SidebarAction::DropSessions {
            sessions: vec![a.id(), a.id()],
            workspace: w,
            destination: 0,
        },
    ] {
        assert!(
            !remote.fixture.core.sidebar_action(window, action.clone()),
            "{action:?}"
        );
    }
    assert!(remote.runner.operations().is_empty());
    assert_eq!(remote.rows(), vec![a.id()]);
    assert!(remote.fixture.core.sidebar_action(
        window,
        SidebarAction::SelectSessions {
            active: a.id(),
            selection: vec![a.id()],
        }
    ));
}

#[test]
fn a_refused_gesture_shows_the_servers_reason_over_its_row() {
    let (a, w) = (session("a"), Uuid::new_v4());
    let mut remote = Remote::showing(w, vec![a.clone()]);
    let dir = tempfile::tempdir().unwrap();
    remote.fixture.core.set_hud_body_dir(dir.path().join("bodies"));
    let link = remote.link();
    remote.close(&link, "ssh exited");
    let window = remote.window;
    remote.fixture.core.sidebar_action(
        window,
        SidebarAction::RenameSession {
            session: a.id(),
            name: "x".to_owned(),
        },
    );
    let spec = remote
        .row(a.id())
        .overlay
        .effective_hud_spec()
        .expect("an error panel over the row");
    assert_eq!(spec.message, "Rename Session: box is not connected");
    assert!(remote.runner.operations().is_empty());
}

#[test]
fn the_menu_and_palette_send_pane_and_move_actions_to_the_server() {
    let (a, other) = (session_with(Uuid::new_v4(), "a", vec![pane(), pane()]), Uuid::new_v4());
    let mut remote = Remote::opened(&server_version());
    remote.snapshot(snapshot(vec![
        workspace(Uuid::new_v4(), "w", vec![a.clone()]),
        workspace(other, "x", vec![]),
    ]));
    let window = remote.window;
    remote.store_mut().select_session(Some(a.id()));
    let (primary, split) = {
        let row = remote.row(a.id());
        (row.pane_identity, row.split_pane_identity)
    };
    for command in [PaletteCommand::SwapPanes, PaletteCommand::CloseSplit] {
        remote.fixture.core.perform_menu_command(window, command);
        remote.settle_actions();
    }
    remote.fixture.core.toggle_palette(window, PaletteMode::Actions);
    let row = PaletteAction::MoveSession { workspace: other };
    assert!(remote.fixture.core.palette_entry_enabled(window, &row));
    remote.fixture.core.run_palette_entry(window, &row);
    remote.settle_actions();
    let lines = remote.runner.operations();
    let a_row = wire(a.id());
    assert!(
        lines[0].contains(&format!("session swap --target {a_row} --expect-panes")),
        "{}",
        lines[0]
    );
    assert!(lines[1].contains(&format!("session split close --target {a_row} --expect-panes")));
    assert!(
        lines[2].contains(&format!("session move --target {a_row} --op-id")),
        "{}",
        lines[2]
    );
    let row = remote.row(a.id());
    assert!(row.split.exists);
    assert_eq!((row.pane_identity, row.split_pane_identity), (primary, split));
    assert_eq!(remote.store().workspace(other).map(|w| w.sessions.len()), Some(0));
}

#[test]
fn the_palette_move_row_is_off_while_disconnected() {
    let (a, other) = (session("a"), Uuid::new_v4());
    let mut remote = Remote::opened(&server_version());
    remote.snapshot(snapshot(vec![
        workspace(Uuid::new_v4(), "w", vec![a.clone()]),
        workspace(other, "x", vec![]),
    ]));
    let window = remote.window;
    remote.store_mut().select_session(Some(a.id()));
    let link = remote.link();
    remote.close(&link, "ssh exited");
    remote.fixture.core.toggle_palette(window, PaletteMode::Actions);
    let row = PaletteAction::MoveSession { workspace: other };
    assert!(!remote.fixture.core.palette_entry_enabled(window, &row));
}

#[test]
fn the_gui_hides_a_shown_server_scratch_on_the_server() {
    let mut a = session_with(Uuid::new_v4(), "a", vec![pane(), pane()]);
    a.fields.scratch = Some(CatalogScratch {
        pane: pane(),
        shown: true,
    });
    let mut remote = Remote::showing(Uuid::new_v4(), vec![a.clone()]);
    let window = remote.window;
    remote.store_mut().select_session(Some(a.id()));
    let origin = ActionOrigin { window, quick: false };
    remote.fixture.core.perform_builtin(origin, BuiltinAction::ToggleSplit);
    remote.settle_actions();
    assert!(remote.row(a.id()).scratch_active, "shown until the catalog hides it");
    let indicator = AgentIndicator {
        status: AgentStatus::Blocked,
        status_pane: Some(StatusPane::Left),
        ..AgentIndicator::default()
    };
    remote.fixture.core.reveal_blocked_pane(a.id(), Some(&indicator));
    assert!(remote.row(a.id()).scratch_active, "reveal");
    let lines = remote.runner.operations();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].contains(&format!("session scratch off --target {} --op-id", wire(a.id()))));
    assert_eq!(remote.rows(), vec![a.id()]);
}

#[test]
fn a_request_whose_window_closed_before_the_reply_answers_its_outcome_unknown() {
    let (a, w) = (session("a"), Uuid::new_v4());
    let mut remote = Remote::showing(w, vec![a.clone()]);
    let request = Request {
        cmd: session_cmd(SessionCmd::Rename),
        target: Some(wire(a.id())),
        args: Some(args(|a| a.name = Some("renamed".to_owned()))),
    };
    let Dispatched::Pending { resume, .. } = remote.fixture.core.begin(&request) else {
        panic!("the rename waits for the server's reply");
    };
    remote.fixture.core.close_window(remote.window);
    remote.fixture.core.commit();
    let response = resume(&mut remote.fixture.core).finish_now(&mut remote.fixture.core);
    assert_eq!(
        response.error.as_deref(),
        Some("box did not answer Rename Session; its outcome is unknown until box can be asked")
    );
}

/// Upstream's batch close (#999): several targets close on the server as one command.
#[test]
fn a_batch_close_is_one_server_command() {
    let (a, b, w) = (session("a"), session("b"), Uuid::new_v4());
    let mut remote = Remote::showing(w, vec![a.clone(), b.clone()]);
    let response = remote.fixture.send(
        session_cmd(SessionCmd::Close),
        None,
        args(|args| args.targets = Some(vec![wire(a.id()), wire(b.id())])),
    );
    assert!(response.ok, "{response:?}");
    let lines = remote.runner.operations();
    assert_eq!(lines.len(), 1, "{lines:?}");
    let batch = format!(
        "session close --target {} --target {} --op-id",
        wire(a.id()),
        wire(b.id())
    );
    assert!(lines[0].contains(&batch), "{lines:?}");
}

#[test]
fn a_request_the_window_cannot_send_is_refused_with_its_reason() {
    let (a, w) = (session("a"), Uuid::new_v4());
    let mut remote = Remote::showing(w, vec![a.clone()]);
    let response = remote.fixture.send(
        session_cmd(SessionCmd::New),
        None,
        args(|args| {
            args.command = Some("make".to_owned());
            args.wait = Some(true);
        }),
    );
    assert_eq!(
        response.error.as_deref(),
        Some("--wait is not available in a remote window")
    );
    assert!(remote.runner.operations().is_empty());
}

#[test]
fn a_gesture_whose_reply_is_lost_shows_it_and_a_created_row_already_shown_is_selected() {
    let (a, b, w) = (session("a"), session("b"), Uuid::new_v4());
    let mut remote = Remote::showing(w, vec![a.clone(), b.clone()]);
    let dir = tempfile::tempdir().unwrap();
    remote.fixture.core.set_hud_body_dir(dir.path().join("bodies"));
    let window = remote.window;
    remote.store_mut().select_session(Some(a.id()));
    *remote.runner.created.lock().unwrap() = Some(b.id());
    assert!(
        remote
            .fixture
            .core
            .sidebar_action(window, SidebarAction::NewSessionInCurrent)
    );
    remote.settle_actions();
    assert_eq!(remote.store().selected_session_id(), Some(b.id()));
    assert!(
        remote.store().can_navigate_history(false),
        "the person asked for the row"
    );
    remote.runner.lose.store(true, Ordering::SeqCst);
    remote.fixture.core.sidebar_action(
        window,
        SidebarAction::RenameSession {
            session: a.id(),
            name: "x".to_owned(),
        },
    );
    remote.settle_actions();
    let spec = remote.row(a.id()).overlay.effective_hud_spec().expect("an error panel");
    assert_eq!(
        spec.message,
        "Rename Session: box did not answer Rename Session; its outcome is unknown until box can be asked"
    );
}

#[test]
fn a_gesture_the_server_refuses_shows_the_servers_error_over_its_row() {
    let (a, w) = (session("a"), Uuid::new_v4());
    let mut remote = Remote::showing(w, vec![a.clone()]);
    let dir = tempfile::tempdir().unwrap();
    remote.fixture.core.set_hud_body_dir(dir.path().join("bodies"));
    let window = remote.window;
    *remote.runner.refuse.lock().unwrap() = Some("the name is taken on box".to_owned());
    remote.fixture.core.sidebar_action(
        window,
        SidebarAction::RenameSession {
            session: a.id(),
            name: "x".to_owned(),
        },
    );
    remote.settle_actions();
    let spec = remote.row(a.id()).overlay.effective_hud_spec().expect("an error panel");
    assert_eq!(spec.message, "Rename Session: the name is taken on box");
}

#[test]
fn toggle_split_in_a_remote_window_hides_the_same_axis_and_transposes_another() {
    let a = session_with(Uuid::new_v4(), "a", vec![pane(), pane()]);
    let mut remote = Remote::showing(Uuid::new_v4(), vec![a.clone()]);
    let window = remote.window;
    remote.store_mut().select_session(Some(a.id()));
    assert!(remote.row(a.id()).split.shown);
    assert_eq!(remote.row(a.id()).split.axis, SplitAxis::LeftRight);
    let origin = ActionOrigin { window, quick: false };
    for action in [BuiltinAction::ToggleHorizontalSplit, BuiltinAction::ToggleSplit] {
        remote.fixture.core.perform_builtin(origin, action);
        remote.settle_actions();
    }
    let lines = remote.runner.operations();
    let row = wire(a.id());
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(
        lines[0].contains(&format!("session split visibility on --target {row} --axis horizontal")),
        "{}",
        lines[0]
    );
    assert!(
        lines[1].contains(&format!("session split visibility off --target {row} --axis vertical")),
        "{}",
        lines[1]
    );
    assert!(remote.row(a.id()).split.shown, "shown until the catalog says otherwise");
}

#[test]
fn a_request_whose_window_closed_and_opened_again_before_the_reply_answers_its_outcome_unknown() {
    let (a, w) = (session("a"), Uuid::new_v4());
    let mut remote = Remote::showing(w, vec![a.clone()]);
    remote.runner.lose.store(true, Ordering::SeqCst);
    let request = Request {
        cmd: session_cmd(SessionCmd::Rename),
        target: Some(wire(a.id())),
        args: Some(args(|a| a.name = Some("renamed".to_owned()))),
    };
    let Dispatched::Pending { resume, .. } = remote.fixture.core.begin(&request) else {
        panic!("the rename waits for the server's reply");
    };
    remote.fixture.core.close_window(remote.window);
    let _ = remote.fixture.core.commit();
    assert_eq!(answered_id(&remote.open("box")), Some(remote.window));
    let Dispatched::Done(response) = resume(&mut remote.fixture.core) else {
        panic!("the reply of the closed run can no longer come");
    };
    assert_eq!(
        response.error.as_deref(),
        Some("box did not answer Rename Session; its outcome is unknown until box can be asked")
    );
}

#[test]
fn close_split_over_a_shown_scratch_hides_the_scratch_and_a_row_without_a_split_sends_nothing() {
    let mut a = session_with(Uuid::new_v4(), "a", vec![pane(), pane()]);
    a.fields.scratch = Some(CatalogScratch {
        pane: pane(),
        shown: true,
    });
    let b = session("b");
    let w = Uuid::new_v4();
    let mut remote = Remote::showing(w, vec![a.clone(), b.clone()]);
    let window = remote.window;
    remote.store_mut().select_session(Some(a.id()));
    remote
        .fixture
        .core
        .perform_menu_command(window, PaletteCommand::CloseSplit);
    remote.store_mut().select_session(Some(b.id()));
    remote
        .fixture
        .core
        .perform_menu_command(window, PaletteCommand::CloseSplit);
    remote.settle_actions();
    assert!(!remote.fixture.core.sidebar_action(
        window,
        SidebarAction::RenameWorkspace {
            workspace: w,
            name: "  ".to_owned(),
        }
    ));
    let lines = remote.runner.operations();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].contains(&format!("session scratch off --target {} --op-id", wire(a.id()))));
}

#[test]
fn a_gesture_in_a_closed_remote_window_sends_nothing() {
    let (a, w) = (session("a"), Uuid::new_v4());
    let mut remote = Remote::showing(w, vec![a.clone()]);
    let window = remote.window;
    remote.fixture.core.close_window(window);
    remote.fixture.core.commit();
    assert!(!remote.fixture.core.new_remote_session(window, w));
    assert!(
        !remote
            .fixture
            .core
            .remote_sidebar_action(window, SidebarAction::NewWorkspace)
    );
    assert!(remote.runner.operations().is_empty());
}

// MARK: - an agterm-server

/// agterm-server's `version` (upstream's `ControlResult`): no `conformance` block, which only this build adds.
fn agterm_server_version() -> Value {
    json!({"ok": true, "result": {
        "app": {"version": "0.42.3", "commit": "0a844715"}, "headless": true,
        "versions": {"server": "0.42.3", "protocol": 1, "catalog": 1}
    }})
}

#[test]
fn a_remote_window_onto_an_agterm_server_speaks_agtermctl_and_attaches_through_its_zmx() {
    let mut remote = Remote::opened_onto("agterm:studio", &agterm_server_version());
    let probe = remote
        .runner
        .lines()
        .into_iter()
        .find(|line| line.contains("version"))
        .unwrap();
    assert!(
        probe.contains("agtermctl version --json") && !probe.contains("ngtermctl"),
        "{probe}"
    );
    let tail = crate::remote::ssh::catalog_tail(crate::remote::origin::OriginForm {
        shell: crate::remote::origin::OriginShell::Posix,
        peer: crate::remote::peer::RemotePeer::Agterm,
    });
    let script = remote.link().0.borrow().argv.last().unwrap().clone();
    let quoted = crate::command_restore::shell_quoted_line(&[tail.as_str()]);
    assert!(script == tail || script.contains(&quoted), "{script}");

    let identity = Uuid::new_v4();
    let daemon = format!("agterm-{}", identity.simple());
    let build = session_with(
        Uuid::new_v4(),
        "build",
        vec![catalog::pane_with(identity, Some(&daemon))],
    );
    remote.snapshot(snapshot(vec![workspace(Uuid::new_v4(), "w", vec![build.clone()])]));
    assert_eq!(remote.state(), CatalogState::Connected);
    let attach = readable(remote.row(build.id()).launch.command.as_deref().unwrap());
    assert!(attach.contains(&daemon) && attach.contains("ZMX_DIR"), "{attach}");
    assert!(!attach.contains(crate::live::DIRECTORY_VARIABLE), "{attach}");

    let row = wire(build.id());
    let response = remote.fixture.send(
        session_cmd(SessionCmd::Rename),
        Some(&row),
        args(|a| a.name = Some("renamed".to_owned())),
    );
    assert!(response.ok, "{response:?}");
    let operations = remote.runner.operations();
    assert_eq!(operations.len(), 1, "{operations:?}");
    assert!(
        operations[0].contains(&format!("agtermctl session rename --target {row} --op-id")),
        "{}",
        operations[0]
    );
    assert!(
        operations[0].ends_with("--epoch e1 --json -- renamed"),
        "{}",
        operations[0]
    );
}

/// The catalog brings the page companions, so an agterm before v0.44.0, whose stream has no `companions`, lacks none.
#[test]
fn the_note_of_a_row_of_an_agterm_window_names_no_page_companions() {
    let mut remote = Remote::opened_onto("agterm:studio", &agterm_server_version());
    let build = session("build");
    remote.snapshot(snapshot(vec![workspace(Uuid::new_v4(), "w", vec![build.clone()])]));
    let stream = remote.links().last().cloned().expect("the stream of the row");
    assert_eq!(stream.0.borrow().key.unwrap().session, build.id());
    let hello = json!({"kind": "hello", "gen": 1, "rev": 1,
        "hello": {"version": 1, "kinds": ["status"], "mode": "presenter"}});
    remote.line_on(&stream, &serde_json::to_vec(&hello).unwrap());
    assert!(!remote.fixture.core.origin_speaks(build.id(), "companions"));

    let parts = remote.fixture.core.titlebar_parts(remote.window);
    let note = crate::titlebar::compose(&parts, crate::persist::settings::ToolbarMode::Normal).peer_note;

    assert_eq!(
        note,
        crate::remote::peer::limits_note(crate::remote::peer::RemotePeer::Agterm)
    );
}

// MARK: - server-kept flag and tint

impl Remote {
    /// A connected remote window over a server that keeps flag and tint: its workspace `w` carries a tint field.
    fn keeping_marks(w: Uuid, sessions: Vec<frames::CatalogSession>) -> Self {
        let mut remote = Self::opened(&server_version());
        let mut kept = workspace(w, "w", sessions);
        kept.tint = Some(String::new());
        remote.snapshot(snapshot(vec![kept]));
        remote
    }
}

fn marked(session: &frames::CatalogSession, flagged: bool, tint: &str, parts: &[&str]) -> frames::CatalogSessionFields {
    let mut fields = session.fields.clone();
    fields.flagged = Some(flagged);
    fields.tint = Some(tint.to_owned());
    fields.tint_on = (!parts.is_empty()).then(|| parts.iter().map(|part| (*part).to_owned()).collect());
    fields
}

/// Upstream's `applyCatalogMarks` (#999): a row takes the server's flag and tint, a cleared tint included, and a
/// server predating them leaves the ones set here.
#[test]
fn a_row_takes_the_servers_flag_and_tint_and_an_older_server_leaves_them_here() {
    use crate::model::{SidebarTint, TintColor, TintParts};
    let (a, w) = (session("a"), Uuid::new_v4());
    let mut remote = Remote::keeping_marks(w, vec![a.clone()]);
    remote.delta(1, CatalogChange::SessionChanged(marked(&a, true, "red", &["name"])));
    assert!(remote.row(a.id()).flagged);
    assert_eq!(
        remote.row(a.id()).tint,
        Some(SidebarTint::new(TintColor::Red, TintParts::NAME))
    );
    remote.delta(
        2,
        CatalogChange::WorkspaceChanged {
            id: w,
            name: "w".to_owned(),
            tint: Some("green".to_owned()),
            tint_on: None,
        },
    );
    assert_eq!(
        remote.store().workspace(w).unwrap().tint,
        Some(SidebarTint::on_icon(TintColor::Green))
    );
    remote.delta(3, CatalogChange::SessionChanged(marked(&a, false, "", &[])));
    assert!(!remote.row(a.id()).flagged);
    assert_eq!(remote.row(a.id()).tint, None);

    let (b, older) = (session("b"), Uuid::new_v4());
    let mut remote = Remote::showing(older, vec![b.clone()]);
    remote.store_mut().set_flag(true, b.id());
    remote
        .store_mut()
        .set_session_tint(Some(SidebarTint::on_icon(TintColor::Red)), b.id());
    let mut renamed = b.fields.clone();
    renamed.name = "renamed".to_owned();
    remote.delta(1, CatalogChange::SessionChanged(renamed));
    assert!(remote.row(b.id()).flagged, "an older server sends no flag");
    assert_eq!(remote.row(b.id()).tint, Some(SidebarTint::on_icon(TintColor::Red)));
}

/// Upstream's `runsLocally` (#999): flag and tint go to a server that keeps them, decided against its own flag; one
/// predating them keeps both here, as a flagged-order move always does.
#[test]
fn flag_and_tint_go_to_a_server_that_keeps_them_and_stay_here_otherwise() {
    let (a, w) = (session("a"), Uuid::new_v4());
    let mut remote = Remote::keeping_marks(w, vec![a.clone()]);
    let target = wire(a.id());
    let flagged = remote
        .fixture
        .send(session_cmd(SessionCmd::Flag), Some(&target), Args::default());
    assert!(flagged.ok, "{flagged:?}");
    let tinted = remote.fixture.send(
        Command::Workspace(WorkspaceCmd::Tint),
        Some(&wire(w)),
        args(|a| {
            a.mode = Some("set".to_owned());
            a.tint = Some("red".to_owned());
        }),
    );
    assert!(tinted.ok, "{tinted:?}");
    let lines = remote.runner.operations();
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(
        lines[0].contains(&format!("session flag on --target {target} --op-id")),
        "{lines:?}"
    );
    assert!(
        lines[1].contains(&format!("workspace tint red --target {} --op-id", wire(w))),
        "{lines:?}"
    );
    assert!(!remote.row(a.id()).flagged, "the catalog says when it is flagged");

    let (b, older) = (session("b"), Uuid::new_v4());
    let mut remote = Remote::showing(older, vec![b.clone()]);
    let flagged = remote
        .fixture
        .send(session_cmd(SessionCmd::Flag), Some(&wire(b.id())), Args::default());
    assert!(flagged.ok, "{flagged:?}");
    assert!(remote.row(b.id()).flagged);
    assert!(remote.runner.operations().is_empty());
}

/// Upstream's `aWorkspaceCreatedCollapsedFoldsWhenItsRowArrivesAfterOtherChanges` and
/// `aWorkspaceCreatedCollapsedThatArrivedFirstIsFoldedThroughTheSidebar`: a fold is this machine's, made once the row
/// is here.
#[test]
fn a_workspace_created_collapsed_folds_whether_its_row_comes_before_or_after_the_reply() {
    let (a, w) = (session("a"), Uuid::new_v4());
    let new_collapsed = |remote: &mut Remote| {
        let response = remote.fixture.send(
            Command::Workspace(WorkspaceCmd::New),
            None,
            args(|a| a.collapsed = Some(true)),
        );
        assert!(response.ok, "{response:?}");
        remote.settle_actions();
    };
    let added = |id: Uuid| CatalogChange::WorkspaceAdded {
        workspace: workspace(id, "new", Vec::new()),
        index: 1,
    };

    let mut remote = Remote::showing(w, vec![a.clone()]);
    let later = Uuid::new_v4();
    *remote.runner.created.lock().unwrap() = Some(later);
    new_collapsed(&mut remote);
    remote.delta(1, CatalogChange::SessionChanged(a.fields.clone()));
    remote.delta(2, added(later));
    assert!(!remote.store().workspace(later).unwrap().is_expanded);

    let mut remote = Remote::showing(w, vec![a]);
    let first = Uuid::new_v4();
    remote.delta(1, added(first));
    assert!(remote.store().workspace(first).unwrap().is_expanded);
    *remote.runner.created.lock().unwrap() = Some(first);
    new_collapsed(&mut remote);
    assert!(!remote.store().workspace(first).unwrap().is_expanded);
}

/// Upstream's remote branches of `WorkspaceSidebar+ContextMenu.swift` and `+TintMenu.swift` and Clear Flagged (#999):
/// the menus' flag and tint go to a server that keeps them, as the value each row should have.
#[test]
fn the_menus_flag_and_tint_go_to_a_server_that_keeps_them() {
    use crate::model::{TintChoice, TintColor, TintValue};
    let (a, w) = (session("a"), Uuid::new_v4());
    let mut remote = Remote::keeping_marks(w, vec![a.clone()]);
    let window = remote.window;
    let core = &mut remote.fixture.core;
    assert!(core.sidebar_action(window, SidebarAction::ToggleFlags(vec![a.id()])));
    assert!(core.sidebar_action(window, SidebarAction::ToggleWorkspaceFlags(w)));
    let red = TintChoice::Color(Some(TintValue::Named(TintColor::Red)));
    assert!(core.sidebar_action(
        window,
        SidebarAction::TintSessions {
            sessions: vec![a.id()],
            choice: red
        }
    ));
    assert!(core.sidebar_action(
        window,
        SidebarAction::TintWorkspace {
            workspace: w,
            choice: red
        }
    ));
    let mut flagged = a.fields.clone();
    flagged.flagged = Some(true);
    remote.delta(1, CatalogChange::SessionChanged(flagged));
    remote.store_mut().set_flag(false, a.id());
    remote
        .fixture
        .core
        .perform_menu_command(window, PaletteCommand::ClearFlagged);
    remote.settle_actions();
    let lines = remote.runner.operations();
    let (row, ws) = (wire(a.id()), wire(w));
    let expected = [
        format!("session flag on --target {row} --op-id"),
        format!("workspace flag on --target {ws} --op-id"),
        format!("session tint red --on icon --target {row} --op-id"),
        format!("workspace tint red --on icon --target {ws} --op-id"),
        "session flag clear --op-id".to_owned(),
    ];
    assert_eq!(lines.len(), expected.len(), "{lines:?}");
    for words in expected {
        assert!(lines.iter().any(|line| line.contains(&words)), "{words} in {lines:?}");
    }
    assert!(remote.row(a.id()).tint.is_none(), "the catalog says when it is tinted");
}

/// Upstream's `sendFlag`: a toggle sends only the rows whose flag on the server differs from the one they all take.
#[test]
fn a_flag_toggle_sends_only_the_rows_it_changes() {
    let (a, b, w) = (session("a"), session("b"), Uuid::new_v4());
    let mut remote = Remote::keeping_marks(w, vec![a.clone(), b.clone()]);
    let mut flagged = a.fields.clone();
    flagged.flagged = Some(true);
    remote.delta(1, CatalogChange::SessionChanged(flagged));
    let window = remote.window;
    let toggle = SidebarAction::ToggleFlags(vec![a.id(), b.id()]);
    assert!(remote.fixture.core.sidebar_action(window, toggle));
    remote.settle_actions();
    let lines = remote.runner.operations();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(
        lines[0].contains(&format!("session flag on --target {} --op-id", wire(b.id()))),
        "{lines:?}"
    );
}

/// Upstream's `menuTint`: a Show On pick is remembered before the tint goes to the server, so the next color starts
/// an untinted row on it.
#[test]
fn a_show_on_pick_in_a_window_whose_server_keeps_tints_is_remembered() {
    use crate::model::{TintChoice, TintColor, TintParts, TintValue};
    let (a, w) = (session("a"), Uuid::new_v4());
    let mut remote = Remote::keeping_marks(w, vec![a.clone()]);
    let window = remote.window;
    let core = &mut remote.fixture.core;
    let pick = |choice| SidebarAction::TintSessions {
        sessions: vec![a.id()],
        choice,
    };
    assert!(
        core.sidebar_action(window, pick(TintChoice::Parts(TintParts::NAME))),
        "a new pick is news for the menus"
    );
    assert_eq!(core.tint_placement(), TintParts::NAME);
    assert!(
        remote.runner.operations().is_empty(),
        "an untinted row has nothing to show"
    );
    let red = TintChoice::Color(Some(TintValue::Named(TintColor::Red)));
    assert!(remote.fixture.core.sidebar_action(window, pick(red)));
    remote.settle_actions();
    let lines = remote.runner.operations();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(
        lines[0].contains(&format!("session tint red --on name --target {} --op-id", wire(a.id()))),
        "{lines:?}"
    );
}

/// Upstream's `ClearFlags`, `workspaceAllFlagged` and `workspaceHasSessions`: flags reach the rows this window
/// detached, which Clear Flagged unflags and the workspace menu counts.
#[test]
fn clear_flagged_and_the_workspace_flags_reach_the_detached_rows() {
    let (a, w) = (session("a"), Uuid::new_v4());
    let mut remote = Remote::keeping_marks(w, vec![a.clone()]);
    remote.delta(1, CatalogChange::SessionChanged(marked(&a, true, "", &[])));
    let window = remote.window;
    assert!(
        remote
            .fixture
            .core
            .sidebar_action(window, SidebarAction::DetachSessions(vec![a.id()]))
    );
    assert!(remote.store().session(a.id()).is_none(), "detached");
    assert_eq!(
        remote
            .fixture
            .core
            .remote_window_facts(window)
            .and_then(|facts| facts.workspace_flags.get(&w).copied()),
        Some(crate::remote::catalog::WorkspaceFlags {
            has_sessions: true,
            all_flagged: true,
        })
    );
    let cleared = remote.fixture.send(
        session_cmd(SessionCmd::Flag),
        None,
        args(|args| {
            args.mode = Some("clear".to_owned());
            args.window = Some(wire(window));
        }),
    );
    assert!(cleared.ok, "{cleared:?}");
    let lines = remote.runner.operations();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].contains("session flag clear --op-id"), "{lines:?}");
}

/// Upstream's `marksBlocked`: flag and tint the server keeps are off while it cannot be asked; an older server leaves
/// them on.
#[test]
fn flag_and_clear_flagged_are_off_while_a_server_that_keeps_them_is_offline() {
    use crate::palette_catalog::PaletteFacts;
    let offline = |mut remote: Remote, row: &frames::CatalogSession| {
        remote.delta(1, CatalogChange::SessionChanged(marked(row, true, "", &[])));
        let link = remote.link();
        remote.close(&link, "gone");
        let core = &remote.fixture.core;
        let context = core.palette_context(remote.window);
        let enabled =
            [PaletteCommand::ToggleFlag, PaletteCommand::ClearFlagged].map(|command| command.is_enabled(&context));
        let on_server = core
            .remote_window_facts(remote.window)
            .is_some_and(|facts| facts.marks_on_server);
        (context.has(PaletteFacts::REMOTE_MARKS), on_server, enabled)
    };
    let (a, w) = (session("a"), Uuid::new_v4());
    assert_eq!(
        offline(Remote::keeping_marks(w, vec![a.clone()]), &a),
        (true, true, [false, false])
    );
    let (b, older) = (session("b"), Uuid::new_v4());
    let mut remote = Remote::showing(older, vec![b.clone()]);
    remote.store_mut().set_flag(true, b.id());
    assert_eq!(offline(remote, &b), (false, false, [true, true]));
}

/// Upstream's `aTerminateOnAServerRowIsAClose`: a terminate reaches the server as a close, an undoable one too.
#[test]
fn a_terminate_of_a_remote_windows_row_goes_to_the_server_as_a_close() {
    let (a, b, w) = (session("a"), session("b"), Uuid::new_v4());
    let mut remote = Remote::opened(&server_version());
    remote.snapshot(snapshot(vec![workspace(w, "w", vec![a.clone(), b.clone()])]));
    let row = wire(a.id());
    let response = remote
        .fixture
        .send(session_cmd(SessionCmd::Terminate), Some(&row), Args::default());
    assert!(response.ok, "{response:?}");
    let operations = remote.runner.operations();
    assert_eq!(operations.len(), 1, "{operations:?}");
    assert!(
        operations[0].contains(&format!("session close --target {row} --op-id")),
        "{operations:?}"
    );
    let other = wire(b.id());
    let undoable = remote.fixture.send(
        session_cmd(SessionCmd::Terminate),
        Some(&other),
        args(|a| a.undoable = Some(true)),
    );
    assert!(undoable.ok, "{undoable:?}");
    let operations = remote.runner.operations();
    assert_eq!(operations.len(), 2, "{operations:?}");
    assert!(
        operations[1].contains(&format!("session close --target {other} --undoable --op-id")),
        "{operations:?}"
    );
}

/// Upstream's `testAMovedCompanionGoesToTheServerAtItsIndexPastDetachedRowsAndMovesHereOnlyWithTheCatalog`.
#[test]
fn a_moved_companion_goes_to_the_server_at_its_index_past_detached_rows_and_moves_here_only_with_the_catalog() {
    let (first, second) = (session("first"), session("second"));
    let child = |name: &str, parent: &frames::CatalogSession| {
        let mut row = session(name);
        row.fields.parent = Some(parent.id());
        row
    };
    let (companion, detached, resident) = (child("c", &first), child("d", &second), child("r", &second));
    let rows = vec![
        first.clone(),
        companion.clone(),
        second.clone(),
        detached.clone(),
        resident.clone(),
    ];
    let mut remote = Remote::showing(Uuid::new_v4(), rows);
    let window = remote.window;
    assert!(
        remote
            .fixture
            .core
            .sidebar_action(window, SidebarAction::DetachSessions(vec![detached.id()]))
    );
    remote.settle_actions();
    let before = remote.runner.operations().len();

    let action = SidebarAction::MoveCompanion {
        session: companion.id(),
        parent: second.id(),
        index: Some(0),
    };
    assert!(remote.fixture.core.sidebar_action(window, action));
    remote.settle_actions();

    let lines = remote.runner.operations();
    assert_eq!(lines.len(), before + 1, "{lines:#?}");
    let expected = format!(
        "session move --target {} --parent {} --index 1 --op-id",
        wire(companion.id()),
        wire(second.id())
    );
    assert!(lines[before].contains(&expected), "{} lacks {expected}", lines[before]);
    assert_eq!(remote.row(companion.id()).parent_id(), Some(first.id()));
}

/// Upstream's `testAPromotedCompanionAppendedToItsWorkspaceGoesToTheServerAsAnAppendPastDetachedRows`.
#[test]
fn a_promoted_companion_appended_to_its_workspace_goes_to_the_server_as_an_append_past_detached_rows() {
    let (first, second, detached) = (session("first"), session("second"), session("d"));
    let mut companion = session("c");
    companion.fields.parent = Some(first.id());
    let w = Uuid::new_v4();
    let rows = vec![first.clone(), companion.clone(), second.clone(), detached.clone()];
    let mut remote = Remote::showing(w, rows);
    let window = remote.window;
    assert!(
        remote
            .fixture
            .core
            .sidebar_action(window, SidebarAction::DetachSessions(vec![detached.id()]))
    );
    remote.settle_actions();
    let before = remote.runner.operations().len();

    let action = SidebarAction::PromoteCompanion {
        session: companion.id(),
        promotion: CompanionPromotion::Workspace(w, None),
    };
    assert!(remote.fixture.core.sidebar_action(window, action));
    remote.settle_actions();

    let lines = remote.runner.operations();
    assert_eq!(lines.len(), before + 1, "{lines:#?}");
    let line = &lines[before];
    assert!(
        line.contains(&format!("session move --target {} --top-level", wire(companion.id()))),
        "{line}"
    );
    assert!(line.ends_with(&format!("-- {}", wire(w))), "{line}");
    assert!(!line.contains("--before") && !line.contains("--after"), "{line}");
    assert_eq!(
        remote.row(companion.id()).parent_id(),
        Some(first.id()),
        "nothing moves here before the catalog reports it"
    );
}

/// A drop in the gap before a shown top-level row pins the promotion to that row, which the server also holds.
#[test]
fn a_companion_dropped_before_a_top_level_row_goes_to_the_server_before_that_row() {
    let (first, second) = (session("first"), session("second"));
    let mut companion = session("c");
    companion.fields.parent = Some(first.id());
    let w = Uuid::new_v4();
    let mut remote = Remote::showing(w, vec![first.clone(), companion.clone(), second.clone()]);
    let window = remote.window;

    let action = SidebarAction::PromoteCompanion {
        session: companion.id(),
        promotion: CompanionPromotion::Workspace(w, Some(1)),
    };
    assert!(remote.fixture.core.sidebar_action(window, action));
    remote.settle_actions();

    let lines = remote.runner.operations();
    assert_eq!(lines.len(), 1, "{lines:#?}");
    let expected = format!(
        "session move --target {} --top-level --before {} --op-id",
        wire(companion.id()),
        wire(second.id())
    );
    assert!(lines[0].contains(&expected), "{} lacks {expected}", lines[0]);
}

/// A promotion the window's tree refuses shows the reason over its row and sends nothing.
#[test]
fn a_refused_promotion_shows_its_reason_over_the_row_and_sends_nothing() {
    let first = session("first");
    let w = Uuid::new_v4();
    let mut remote = Remote::showing(w, vec![first.clone()]);
    let dir = tempfile::tempdir().unwrap();
    remote.fixture.core.set_hud_body_dir(dir.path().join("bodies"));
    let window = remote.window;

    let action = SidebarAction::PromoteCompanion {
        session: first.id(),
        promotion: CompanionPromotion::Workspace(w, None),
    };
    remote.fixture.core.sidebar_action(window, action);
    remote.settle_actions();

    let spec = remote
        .row(first.id())
        .overlay
        .effective_hud_spec()
        .expect("an error panel over the row");
    assert_eq!(spec.message, "Make Top-Level Session: not a companion");
    assert!(remote.runner.operations().is_empty());
}

/// The server's promotion reaches the window as the row's parent cleared and its move: the row stays the same
/// session, becomes top-level here and the tree announces the change.
#[test]
fn a_promotion_the_catalog_reports_makes_the_row_top_level_in_place() {
    let (first, second) = (session("first"), session("second"));
    let mut companion = session("c");
    companion.fields.parent = Some(first.id());
    let w = Uuid::new_v4();
    let mut remote = Remote::showing(w, vec![first.clone(), companion.clone(), second.clone()]);
    let key = remote.link().0.borrow().key.unwrap();
    let mut promoted = companion.fields.clone();
    promoted.parent = None;
    let frames = [
        CatalogFrame::Delta {
            epoch: "e1".to_owned(),
            rev: 1,
            change: CatalogChange::SessionChanged(promoted),
        },
        CatalogFrame::Delta {
            epoch: "e1".to_owned(),
            rev: 2,
            change: CatalogChange::SessionMoved {
                id: companion.id(),
                workspace: w,
                index: 2,
            },
        },
    ];
    for frame in &frames {
        let line = frames::encode(frame).unwrap();
        remote
            .fixture
            .core
            .viewer_line(key, line.strip_suffix(b"\n").unwrap_or(&line));
    }

    assert!(!remote.fixture.core.commit().tree_changed.is_empty());
    assert_eq!(remote.row(companion.id()).parent_id(), None);
    assert_eq!(remote.rows(), [first.id(), second.id(), companion.id()]);
}

/// Every row of a remote window is its server's, so a control move under another of its rows goes to the server.
#[test]
fn a_control_companion_move_in_a_remote_window_goes_to_the_server() {
    let (first, second) = (session("first"), session("second"));
    let mut companion = session("c");
    companion.fields.parent = Some(first.id());
    let mut remote = Remote::showing(Uuid::new_v4(), vec![first.clone(), companion.clone(), second.clone()]);
    assert_eq!(remote.store().can_move_companion(companion.id(), second.id()), Ok(()));

    let response = remote.fixture.send(
        session_cmd(SessionCmd::CompanionMove),
        Some(&wire(companion.id())),
        args(|a| a.parent = Some(wire(second.id()))),
    );
    remote.settle_actions();

    assert!(response.ok, "{response:?}");
    let lines = remote.runner.operations();
    let expected = format!(
        "session move --target {} --parent {} --op-id",
        wire(companion.id()),
        wire(second.id())
    );
    assert_eq!(lines.len(), 1, "{lines:#?}");
    assert!(lines[0].contains(&expected), "{} lacks {expected}", lines[0]);
    assert_eq!(remote.row(companion.id()).parent_id(), Some(first.id()));
}

/// Upstream's `testWorkspaceOnlyCommandsOnTheRemoteRootAreRefusedBeforeTheyAreSent`: the window adopts the root the
/// server marks, lists it as the tree's root node and refuses the workspace-only commands on it without a send.
#[test]
fn a_remote_window_adopts_the_marked_root_and_refuses_workspace_only_commands_on_it_unsent() {
    let (w, root) = (Uuid::new_v4(), Uuid::new_v4());
    let mut remote = Remote::opened(&server_version());
    let mut top = workspace(root, "", vec![session("top")]);
    top.root = Some(true);
    remote.snapshot(snapshot(vec![workspace(w, "w", vec![session("a")]), top]));
    assert_eq!(remote.store().root_workspace_id(), Some(root));
    let nodes = remote.tree()["workspaces"].clone();
    assert_eq!(nodes[1]["id"], wire(root));
    assert_eq!(nodes[1]["root"], true);
    for target in [wire(root), "root".to_owned()] {
        for (cmd, args) in [
            (WorkspaceCmd::Rename, args(|a| a.name = Some("ops".to_owned()))),
            (WorkspaceCmd::Move, args(|a| a.to = Some("top".to_owned()))),
            (WorkspaceCmd::Delete, Args::default()),
            (
                WorkspaceCmd::Tint,
                args(|a| {
                    a.mode = Some("set".to_owned());
                    a.tint = Some("red".to_owned());
                }),
            ),
        ] {
            let response = remote.fixture.send(Command::Workspace(cmd), Some(&target), args);
            assert_eq!(
                response,
                Response::failure(crate::model::ROOT_REFUSAL),
                "{cmd:?} {target}"
            );
        }
    }
    assert!(remote.runner.operations().is_empty());
}

/// A workspace drag in a remote window with a root counts the named workspaces only: one dropped below three goes to
/// the bottom.
#[test]
fn a_remote_workspace_drop_past_the_last_named_row_goes_to_the_bottom_beside_a_root() {
    let (one, two, three, root) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let mut remote = Remote::opened(&server_version());
    let mut top = workspace(root, "", vec![session("top")]);
    top.root = Some(true);
    remote.snapshot(snapshot(vec![
        workspace(one, "one", vec![session("a")]),
        workspace(two, "two", vec![session("b")]),
        workspace(three, "three", vec![session("c")]),
        top,
    ]));
    let window = remote.window;
    let action = SidebarAction::DropWorkspace {
        workspace: one,
        destination: 2,
    };
    assert!(remote.fixture.core.sidebar_action(window, action));
    remote.settle_actions();
    let lines = remote.runner.operations();
    assert_eq!(lines.len(), 1, "{lines:#?}");
    let expected = format!("workspace move --target {} --to bottom --op-id", wire(one));
    assert!(lines[0].contains(&expected), "{} lacks {expected}", lines[0]);
}

#[test]
fn a_batch_move_to_the_servers_root_is_one_server_command() {
    let (a, b, w, root) = (session("a"), session("b"), Uuid::new_v4(), Uuid::new_v4());
    let mut remote = Remote::opened(&server_version());
    remote.snapshot(snapshot(vec![
        workspace(w, "w", vec![a.clone(), b.clone()]),
        frames::CatalogWorkspace {
            root: Some(true),
            ..workspace(root, "", vec![])
        },
    ]));
    let window = remote.window;
    assert!(remote.fixture.core.sidebar_action(
        window,
        SidebarAction::MoveSessions {
            sessions: vec![a.id(), b.id()],
            workspace: root,
        },
    ));
    remote.settle_actions();
    let lines = remote.runner.operations();
    assert_eq!(lines.len(), 1, "{lines:?}");
    let batch = format!("session move --target {} --target {} ", wire(a.id()), wire(b.id()));
    assert!(lines[0].contains(&batch), "{}", lines[0]);
    assert!(lines[0].ends_with(&format!("-- {}", wire(root))), "{}", lines[0]);
}

#[test]
fn new_top_level_session_asks_the_server_for_its_root_and_nothing_of_one_without() {
    let (a, w, root) = (session("a"), Uuid::new_v4(), Uuid::new_v4());
    let mut remote = Remote::opened(&server_version());
    remote.snapshot(snapshot(vec![
        workspace(w, "w", vec![a.clone()]),
        frames::CatalogWorkspace {
            root: Some(true),
            ..workspace(root, "", vec![])
        },
    ]));
    let window = remote.window;
    remote.store_mut().select_session(Some(a.id()));
    remote
        .fixture
        .core
        .perform_builtin(ActionOrigin { window, quick: false }, BuiltinAction::NewRootSession);
    remote.settle_actions();
    let lines = remote.runner.operations();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(
        lines[0].contains(&format!("session new --workspace {} ", wire(root))),
        "{}",
        lines[0]
    );
    assert_eq!(remote.rows(), vec![a.id()]);

    let mut rootless = Remote::showing(w, vec![a.clone()]);
    let window = rootless.window;
    rootless
        .fixture
        .core
        .perform_builtin(ActionOrigin { window, quick: false }, BuiltinAction::NewRootSession);
    rootless.settle_actions();
    assert!(rootless.runner.operations().is_empty());
}

#[test]
fn the_focus_editor_heads_a_rootless_servers_rows_with_an_inert_top_level_sessions_row() {
    use crate::palette::{PaletteAction, PaletteMode};
    let (a, w, root) = (session("a"), Uuid::new_v4(), Uuid::new_v4());
    let mut rootless = Remote::showing(w, vec![a.clone()]);
    let window = rootless.window;
    rootless.fixture.core.library_mut().set_frontmost(Some(window));
    let rows = rootless.fixture.core.palette_entries(PaletteMode::FocusEditor);
    assert_eq!(rows[0].title, "Top-Level Sessions");
    assert!(!rootless.fixture.core.palette_entry_enabled(window, &rows[0].action));
    assert_eq!(rows[1].action, PaletteAction::ToggleFocusMember(w));
    assert_eq!(rows.len(), 2);

    let mut rooted = Remote::opened(&server_version());
    rooted.snapshot(snapshot(vec![
        workspace(w, "w", vec![a]),
        frames::CatalogWorkspace {
            root: Some(true),
            ..workspace(root, "", vec![])
        },
    ]));
    let window = rooted.window;
    rooted.fixture.core.library_mut().set_frontmost(Some(window));
    let rows = rooted.fixture.core.palette_entries(PaletteMode::FocusEditor);
    let actions: Vec<&PaletteAction> = rows.iter().map(|row| &row.action).collect();
    assert_eq!(
        actions,
        [
            &PaletteAction::ToggleFocusMember(root),
            &PaletteAction::ToggleFocusMember(w)
        ]
    );
    assert!(rooted.fixture.core.palette_entry_enabled(window, &rows[0].action));
}

// MARK: - a program held for this machine's attach

fn claims(command: Option<&str>) -> bool {
    readable(command.expect("an attach")).contains("NGTERM_LIVE_MANAGED_CLAIM=1")
}

/// A session made with a command in a remote window onto `ngterm-headless` waits there for this machine's attach, and
/// the server's own terminal leads it: its row attaches claiming the lead, which lets the program run. A plain
/// session, and the rows this machine did not make, claim nothing.
#[test]
fn a_headless_windows_session_made_with_a_command_attaches_claiming_the_lead() {
    for command in [Some("htop"), None] {
        let (a, w) = (session("a"), Uuid::new_v4());
        let mut remote = Remote::showing(w, vec![a.clone()]);
        let created = session("new");
        *remote.runner.created.lock().unwrap() = Some(created.id());
        let window = wire(remote.window);
        let response = remote.fixture.send(
            session_cmd(SessionCmd::New),
            None,
            args(|args| {
                args.window = Some(window);
                args.command = command.map(str::to_owned);
            }),
        );
        assert_eq!(answered_id(&response), Some(created.id()), "{response:?}");
        assert_eq!(
            remote.runner.operations()[0].contains("--attach-pending"),
            command.is_some()
        );
        remote.delta(
            1,
            CatalogChange::SessionAdded {
                session: created.clone(),
                workspace: w,
                index: 1,
            },
        );
        assert_eq!(
            claims(remote.row(created.id()).launch.command.as_deref()),
            command.is_some(),
            "{command:?}"
        );
        assert!(!claims(remote.row(a.id()).launch.command.as_deref()));
    }
}

/// A scratch shown with a command in a remote window onto `ngterm-headless` waits there for this machine's attach:
/// that attach claims the lead. A scratch shown with no command, or one the server refused, attaches unmanaged.
#[test]
fn a_headless_windows_scratch_shown_with_a_command_attaches_claiming_the_lead() {
    for (command, refused, claimed) in [
        (Some("htop"), false, true),
        (None, false, false),
        (Some("htop"), true, false),
    ] {
        let (a, w) = (session("a"), Uuid::new_v4());
        let mut remote = Remote::showing(w, vec![a.clone()]);
        if refused {
            *remote.runner.refuse.lock().unwrap() = Some("no scratch here".to_owned());
        }
        let window = wire(remote.window);
        let response = remote.fixture.send(
            session_cmd(SessionCmd::Scratch),
            Some(&wire(a.id())),
            args(|args| {
                args.window = Some(window);
                args.mode = Some("on".to_owned());
                args.command = command.map(str::to_owned);
            }),
        );
        assert_eq!(response.ok, !refused, "{response:?}");
        remote.settle_actions();
        let mut shown = a.fields.clone();
        shown.scratch = Some(CatalogScratch {
            pane: pane(),
            shown: true,
        });
        remote.delta(1, CatalogChange::SessionChanged(shown));
        assert_eq!(
            claims(remote.row(a.id()).scratch_command.as_deref()),
            claimed,
            "{command:?} refused {refused}"
        );
    }
}

/// The catalog can list a held session before the reply names it: its attach already runs then and has no role to
/// report while the program waits, so it is replaced at once by an attach that claims the lead.
#[test]
fn a_headless_windows_held_session_listed_before_its_reply_attaches_again_claiming_the_lead() {
    let (a, w) = (session("a"), Uuid::new_v4());
    let mut remote = Remote::showing(w, vec![a.clone()]);
    let created = session("new");
    *remote.runner.created.lock().unwrap() = Some(created.id());
    remote.delta(
        1,
        CatalogChange::SessionAdded {
            session: created.clone(),
            workspace: w,
            index: 1,
        },
    );
    let token = wire(created.panes[0].identity);
    remote
        .fixture
        .core
        .library_mut()
        .store_mut(remote.window)
        .and_then(|store| store.session_mut(created.id()))
        .unwrap()
        .surface
        .replace(Box::new(ngterm_host::fakes::FakeSurface::new(token.clone())));
    let window = wire(remote.window);
    let response = remote.fixture.send(
        session_cmd(SessionCmd::New),
        None,
        args(|args| {
            args.window = Some(window);
            args.command = Some("htop".to_owned());
        }),
    );
    assert_eq!(answered_id(&response), Some(created.id()), "{response:?}");
    let replacements = remote.fixture.core.take_pane_replacements();
    let [replacement] = replacements.as_slice() else {
        panic!("one attach again: {replacements:?}");
    };
    assert_eq!(replacement.token, token);
    assert!(claims(Some(&replacement.command)), "{}", replacement.command);
}

/// A companion row `name` of `parent`.
fn child_of(name: &str, parent: &frames::CatalogSession) -> frames::CatalogSession {
    let mut row = session(name);
    row.fields.parent = Some(parent.id());
    row
}

/// Upstream's remote branch of `moveCompanions`: the rows go in reverse at one index, past the row detached here, so
/// each group lands ahead of the one sent before it.
#[test]
fn several_nested_sessions_go_to_the_server_in_reverse_at_one_index() {
    let (a, b, host) = (session("a"), session("b"), session("host"));
    let (detached, resident) = (child_of("d", &host), child_of("r", &host));
    let rows = [&a, &b, &host, &detached, &resident].map(Clone::clone).to_vec();
    let mut remote = Remote::showing(Uuid::new_v4(), rows);
    let window = remote.window;
    assert!(
        remote
            .fixture
            .core
            .sidebar_action(window, SidebarAction::DetachSessions(vec![detached.id()]))
    );
    remote.settle_actions();
    let before = remote.runner.operations().len();

    let action = SidebarAction::NestSessions {
        sessions: vec![a.id(), b.id()],
        parent: host.id(),
    };
    assert!(remote.fixture.core.sidebar_action(window, action));
    assert!(
        remote.runner.operations().len() <= before + 1,
        "the next row waits for the reply"
    );
    remote.settle_actions();

    let lines = remote.runner.operations().split_off(before);
    assert_eq!(lines.len(), 2, "{lines:#?}");
    for (line, moved) in lines.iter().zip([&b, &a]) {
        let expected = format!(
            "session move --target {} --parent {} --index 1 --op-id",
            wire(moved.id()),
            wire(host.id())
        );
        assert!(line.contains(&expected), "{line} lacks {expected}");
    }
    assert_eq!(remote.row(a.id()).parent_id(), None, "only the catalog moves rows here");
}

/// Upstream's remote branch of `promoteCompanions`: rows before one anchor keep their order; rows after one go in
/// reverse, as each lands right after it.
#[test]
fn several_promoted_companions_go_to_the_server_in_the_order_that_keeps_theirs() {
    for (slot, reversed) in [(None, false), (Some(1), false), (Some(2), true)] {
        let (first, second) = (session("first"), session("second"));
        let (a, b) = (child_of("a", &first), child_of("b", &first));
        let w = Uuid::new_v4();
        let rows = [&first, &a, &b, &second].map(Clone::clone).to_vec();
        let mut remote = Remote::showing(w, rows);
        let window = remote.window;

        let action = SidebarAction::PromoteCompanions {
            sessions: vec![a.id(), b.id()],
            workspace: w,
            slot,
        };
        assert!(remote.fixture.core.sidebar_action(window, action));
        remote.settle_actions();

        let lines = remote.runner.operations();
        assert_eq!(lines.len(), 2, "{lines:#?}");
        let order = if reversed { [&b, &a] } else { [&a, &b] };
        for (line, moved) in lines.iter().zip(order) {
            let target = format!("session move --target {} --top-level", wire(moved.id()));
            assert!(line.contains(&target), "slot {slot:?}: {line} lacks {target}");
            let anchor = match slot {
                None => format!("-- {}", wire(w)),
                Some(1) => format!("--before {}", wire(second.id())),
                _ => format!("--after {}", wire(second.id())),
            };
            assert!(line.contains(&anchor), "slot {slot:?}: {line} lacks {anchor}");
        }
    }
}

/// The first row whose outcome the server does not confirm stops the rest.
#[test]
fn a_row_the_server_does_not_confirm_stops_the_rest_of_the_batch() {
    let (a, b, host) = (session("a"), session("b"), session("host"));
    let mut remote = Remote::showing(Uuid::new_v4(), vec![a.clone(), b.clone(), host.clone()]);
    remote.runner.lose.store(true, Ordering::SeqCst);
    let window = remote.window;
    let action = SidebarAction::NestSessions {
        sessions: vec![a.id(), b.id()],
        parent: host.id(),
    };
    assert!(remote.fixture.core.sidebar_action(window, action));
    remote.settle_actions();
    let lines = remote.runner.operations();
    assert_eq!(lines.len(), 1, "{lines:#?}");
    assert!(lines[0].contains(&wire(b.id())), "{}", lines[0]);
}
