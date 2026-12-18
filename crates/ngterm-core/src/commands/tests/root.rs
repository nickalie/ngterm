//! The top-level sessions as a command target: `root` and the root's id address them, workspace-only commands refuse
//! them (`ControlServerWorkspaceCommandsTests`' root cases).

use ngterm_proto::command::{SessionCmd, WorkspaceCmd};
use ngterm_proto::{Args, Command, Response};
use uuid::Uuid;

use super::{Fixture, answered_affected, answered_id, args, failure, wire};
use crate::model::{FocusMode, ROOT_REFUSAL, Workspace};

impl Fixture {
    fn root(&self) -> Uuid {
        self.store().root_workspace_id().unwrap()
    }

    fn root_sessions(&self) -> Vec<Uuid> {
        self.order(self.root())
    }

    fn on_workspace(&mut self, cmd: WorkspaceCmd, target: &str, args: Args) -> Response {
        self.send(Command::Workspace(cmd), Some(target), args)
    }
}

#[test]
fn workspace_only_commands_refuse_the_root_by_id_prefix_active_and_root() {
    let mut fixture = Fixture::new(0);
    fixture.add_workspace("second", 0);
    let root = fixture.root();
    let top = fixture.add_session(root);
    fixture.store_mut().unwrap().select_session(Some(top));
    let commands = vec![
        (WorkspaceCmd::Select, Args::default()),
        (WorkspaceCmd::Rename, args(|a| a.name = Some("x".into()))),
        (WorkspaceCmd::Delete, Args::default()),
        (WorkspaceCmd::Move, args(|a| a.to = Some("top".into()))),
        (WorkspaceCmd::Collapse, Args::default()),
        (WorkspaceCmd::Expand, Args::default()),
        (
            WorkspaceCmd::Tint,
            args(|a| {
                a.mode = Some("set".into());
                a.tint = Some("red".into());
            }),
        ),
        (WorkspaceCmd::Detach, Args::default()),
    ];
    for target in [wire(root), wire(root)[..8].to_owned(), "active".into(), "root".into()] {
        for (cmd, command_args) in commands.clone() {
            assert_eq!(
                fixture.on_workspace(cmd, &target, command_args),
                failure(ROOT_REFUSAL),
                "{cmd:?} {target}"
            );
        }
    }
    let workspaces = fixture.store().workspaces();
    assert_eq!(workspaces.last().map(Workspace::id), Some(root));
    assert_eq!(workspaces.last().unwrap().name, "");
    assert_eq!(fixture.root_sessions(), [top]);
}

#[test]
fn the_root_target_and_the_roots_id_create_a_session_among_the_top_level_sessions() {
    let mut fixture = Fixture::new(0);
    let root = fixture.root();
    for target in ["root".to_owned(), wire(root)] {
        let created = fixture.session(
            SessionCmd::New,
            None,
            args(|a| {
                a.workspace = Some(target.clone());
                a.no_select = Some(true);
            }),
        );
        let id = answered_id(&created).unwrap();
        assert_eq!(
            fixture.store().workspace_for_session(id).map(Workspace::id),
            Some(root),
            "{target}"
        );
    }
}

#[test]
fn session_move_by_the_root_target_relocates_one_and_several_sessions() {
    let mut fixture = Fixture::new(2);
    let ids = fixture.sessions.clone();
    let single = fixture.session(
        SessionCmd::Move,
        Some(&wire(ids[0])),
        args(|a| a.workspace = Some("root".into())),
    );
    assert_eq!(answered_id(&single), Some(ids[0]));
    let batch = fixture.session(
        SessionCmd::Move,
        None,
        args(|a| {
            a.targets = Some(ids[1..].iter().copied().map(wire).collect());
            a.workspace = Some(wire(fixture.store().root_workspace_id().unwrap()));
        }),
    );
    assert_eq!(answered_affected(&batch), Some(2));
    assert_eq!(fixture.root_sessions(), ids);
}

#[test]
fn anchored_and_step_moves_stay_among_the_top_level_sessions() {
    let mut fixture = Fixture::new(0);
    let root = fixture.root();
    let first = fixture.add_session(root);
    let second = fixture.add_session(root);
    let named = fixture.sessions[0];
    let step = |fixture: &mut Fixture, id: Uuid, edit: fn(&mut Args, Uuid), anchor: Uuid| {
        let response = fixture.session(SessionCmd::Move, Some(&wire(id)), args(|a| edit(a, anchor)));
        assert_eq!(answered_id(&response), Some(id));
    };
    step(&mut fixture, named, |a, anchor| a.after = Some(wire(anchor)), first);
    assert_eq!(fixture.root_sessions(), [first, named, second]);
    step(&mut fixture, second, |a, _| a.to = Some("top".into()), second);
    step(&mut fixture, first, |a, _| a.to = Some("down".into()), first);
    assert_eq!(fixture.root_sessions(), [second, named, first]);
    step(&mut fixture, first, |a, _| a.to = Some("up".into()), first);
    step(&mut fixture, second, |a, _| a.to = Some("bottom".into()), second);
    step(&mut fixture, named, |a, anchor| a.before = Some(wire(anchor)), first);
    assert_eq!(fixture.root_sessions(), [named, first, second]);
}

#[test]
fn workspace_focus_and_flag_act_on_the_root_by_its_target_and_as_active() {
    let mut fixture = Fixture::new(0);
    let root = fixture.root();
    let top = fixture.add_session(root);
    fixture.store_mut().unwrap().select_session(Some(top));
    let focus = |mode: FocusMode| args(move |a| a.mode = Some(mode.wire_name().into()));

    let on = fixture.on_workspace(WorkspaceCmd::Focus, "root", focus(FocusMode::On));
    assert_eq!(answered_id(&on), Some(root));
    assert_eq!(fixture.store().sole_focused_workspace_id(), Some(root));
    fixture.on_workspace(WorkspaceCmd::Focus, "root", focus(FocusMode::Toggle));
    assert!(fixture.store().focus().ids.is_empty());
    fixture.on_workspace(WorkspaceCmd::Focus, "active", focus(FocusMode::Add));
    assert_eq!(fixture.store().focus().ids, [root].into());
    assert!(!fixture.store().focus().enabled);
    fixture.on_workspace(WorkspaceCmd::Focus, "root", focus(FocusMode::Off));
    assert!(fixture.store().focus().ids.is_empty());

    let flagged = fixture.on_workspace(WorkspaceCmd::Flag, "active", args(|a| a.mode = Some("on".into())));
    assert_eq!(answered_id(&flagged), Some(root));
    assert!(fixture.store().session(top).unwrap().flagged);
    fixture.on_workspace(WorkspaceCmd::Flag, "root", Args::default());
    assert!(!fixture.store().session(top).unwrap().flagged);
}

#[test]
fn workspace_go_from_a_top_level_session_enters_the_named_workspaces() {
    let mut fixture = Fixture::new(0);
    let top = fixture.add_session(fixture.root());
    fixture.store_mut().unwrap().select_session(Some(top));
    let step = fixture.send(
        Command::Workspace(WorkspaceCmd::Go),
        None,
        args(|a| a.to = Some("next".into())),
    );
    assert_eq!(answered_id(&step), Some(fixture.workspace));
}

#[test]
fn the_last_named_workspace_is_deleted_leaving_the_root() {
    let mut fixture = Fixture::new(0);
    let only = wire(fixture.workspace);
    let deleted = fixture.on_workspace(WorkspaceCmd::Delete, &only, Args::default());
    assert_eq!(answered_id(&deleted), Some(fixture.workspace));
    assert_eq!(fixture.store().named_workspaces().count(), 0);
    assert!(fixture.store().root_workspace().is_some());
}
