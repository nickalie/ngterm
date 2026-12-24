//! Upstream's `RemoteOperationRequestTests`.

use ngterm_proto::command::{SessionCmd, WorkspaceCmd};
use ngterm_proto::{Args, Command, Request};
use uuid::Uuid;

use super::*;
use crate::catalog::fixture;
use crate::model::{AppStore, NewSession, SidebarTint, TintColor, TintParts, TintUpdate, TintValue};
use crate::pane_env::uuid_string;

/// A command, the field it is asked with and how the field is set.
type FieldCase = (Command, &'static str, fn(&mut Args));

struct Rows {
    store: AppStore,
    workspace: Uuid,
    first: Uuid,
    second: Uuid,
    /// The server's catalog, as the window last mirrored it.
    catalog: Option<CatalogSnapshot>,
}

impl Rows {
    fn new() -> Self {
        let mut store = AppStore::new();
        let workspace = store.add_workspace("w");
        let first = store.add_session(workspace, NewSession::at_cwd("/a")).unwrap();
        let second = store.add_session(workspace, NewSession::at_cwd("/b")).unwrap();
        store.select_session(Some(first));
        Self {
            store,
            workspace,
            first,
            second,
            catalog: None,
        }
    }

    fn parse(&self, cmd: Command, target: Option<Uuid>, configure: impl FnOnce(&mut Args)) -> Parsed {
        let mut args = Args::default();
        configure(&mut args);
        let request = Request {
            cmd,
            target: target.map(uuid_string),
            args: Some(args),
        };
        let sessions: Vec<Uuid> = self.store.sessions().map(crate::model::Session::id).collect();
        let view = CatalogView {
            sessions: &sessions,
            catalog: self.catalog.as_ref(),
            not_connected: None,
        };
        parse(&request, &self.store, &view)
    }
}

fn session(cmd: SessionCmd) -> Command {
    Command::Session(cmd)
}

fn shell(name: Option<&str>, cwd: Option<&str>) -> RemoteShellOptions {
    RemoteShellOptions {
        name: name.map(str::to_owned),
        cwd: cwd.map(str::to_owned),
        command: None,
        tint: None,
    }
}

#[test]
fn a_new_session_lands_in_the_named_workspace_with_its_shell_options() {
    let rows = Rows::new();
    let prefix = uuid_string(rows.workspace)[..8].to_owned();
    let parsed = rows.parse(session(SessionCmd::New), None, |a| {
        a.workspace = Some(prefix);
        a.name = Some("-x".to_owned());
        a.cwd = Some("/srv".to_owned());
    });
    let operation = RemoteOperation::NewSession {
        workspace: rows.workspace,
        anchor: None,
        shell: shell(Some("-x"), Some("/srv")),
    };
    assert_eq!(parsed, Ok((operation, true)));
}

#[test]
fn a_new_session_beside_an_anchor_takes_the_anchors_workspace() {
    let rows = Rows::new();
    let parsed = rows.parse(session(SessionCmd::New), None, |a| {
        a.before = Some(uuid_string(rows.second));
        a.no_select = Some(true);
    });
    let operation = RemoteOperation::NewSession {
        workspace: rows.workspace,
        anchor: Some(RemoteSessionPlacement::Before(rows.second)),
        shell: RemoteShellOptions::default(),
    };
    assert_eq!(parsed, Ok((operation, false)));
    let both = rows.parse(session(SessionCmd::New), None, |a| {
        a.after = Some(uuid_string(rows.first));
        a.workspace = Some(uuid_string(rows.workspace));
    });
    assert_eq!(
        both,
        Err("session.new takes --after/--before or a workspace, not both".to_owned())
    );
    let two = rows.parse(session(SessionCmd::New), None, |a| {
        a.after = Some(uuid_string(rows.first));
        a.before = Some(uuid_string(rows.second));
    });
    assert_eq!(two, Err("use either --after or --before, not both".to_owned()));
}

#[test]
fn a_duplicate_is_a_fresh_shell_after_the_row_in_its_directory() {
    let rows = Rows::new();
    let parsed = rows.parse(session(SessionCmd::Duplicate), Some(rows.first), |_| {});
    let operation = RemoteOperation::NewSession {
        workspace: rows.workspace,
        anchor: Some(RemoteSessionPlacement::After(rows.first)),
        shell: shell(None, Some("/a")),
    };
    assert_eq!(parsed, Ok((operation, true)));
}

#[test]
fn a_scratch_resolves_its_mode_against_the_rows_scratch() {
    let mut rows = Rows::new();
    for (mode, shown) in [(None, true), (Some("on"), true), (Some("off"), false)] {
        let parsed = rows.parse(session(SessionCmd::Scratch), Some(rows.first), |a| {
            a.mode = mode.map(str::to_owned);
        });
        let operation = RemoteOperation::SetScratch {
            session: rows.first,
            shown,
            command: None,
        };
        assert_eq!(parsed, Ok((operation, false)), "{mode:?}");
    }
    rows.store.session_mut(rows.first).unwrap().scratch_active = true;
    let toggled = rows.parse(session(SessionCmd::Scratch), Some(rows.first), |_| {});
    let off = RemoteOperation::SetScratch {
        session: rows.first,
        shown: false,
        command: None,
    };
    assert_eq!(toggled, Ok((off, false)));
    let followed = rows.parse(session(SessionCmd::Scratch), Some(rows.first), |a| {
        a.mode = Some("on".to_owned());
        a.command = Some("htop".to_owned());
        a.follow = Some(true);
    });
    let on = RemoteOperation::SetScratch {
        session: rows.first,
        shown: true,
        command: Some("htop".to_owned()),
    };
    assert_eq!(followed, Ok((on, true)));
}

#[test]
fn a_scratch_refuses_an_expected_scratch_and_a_bad_mode() {
    let rows = Rows::new();
    let expected = rows.parse(session(SessionCmd::Scratch), None, |a| {
        a.scratch = Some("none".to_owned());
    });
    let sideways = rows.parse(session(SessionCmd::Scratch), None, |a| {
        a.mode = Some("sideways".to_owned());
    });
    assert_eq!(
        expected,
        Err("operation receipts are not taken by this ngterm".to_owned())
    );
    assert_eq!(sideways, Err("invalid scratch mode: sideways".to_owned()));
}

#[test]
fn a_companion_lands_under_the_active_session() {
    let rows = Rows::new();
    let parsed = rows.parse(session(SessionCmd::CompanionNew), None, |_| {});
    let operation = RemoteOperation::NewCompanion {
        parent: rows.first,
        shell: RemoteShellOptions::default(),
    };
    assert_eq!(parsed, Ok((operation, true)));
}

#[test]
fn a_companion_with_a_placement_is_refused() {
    let rows = Rows::new();
    let parsed = rows.parse(session(SessionCmd::CompanionNew), None, |a| {
        a.after = Some(uuid_string(rows.second));
    });
    assert_eq!(
        parsed,
        Err("a companion takes no workspace or placement: it lands under its parent".to_owned())
    );
}

#[test]
fn a_split_resolves_its_mode_against_the_row() {
    let mut rows = Rows::new();
    for (mode, shown) in [(None, true), (Some("on"), true), (Some("off"), false)] {
        let parsed = rows.parse(session(SessionCmd::Split), Some(rows.first), |a| {
            a.mode = mode.map(str::to_owned);
            a.axis = Some("horizontal".to_owned());
        });
        let operation = RemoteOperation::SetSplit {
            session: rows.first,
            shown,
            axis: Some("horizontal".to_owned()),
        };
        assert_eq!(parsed, Ok((operation, false)), "{mode:?}");
    }
    let row = rows.store.session_mut(rows.first).unwrap();
    row.split.exists = true;
    row.split.shown = true;
    let toggled = rows.parse(session(SessionCmd::Split), Some(rows.first), |_| {});
    let hide = RemoteOperation::SetSplit {
        session: rows.first,
        shown: false,
        axis: None,
    };
    assert_eq!(toggled, Ok((hide, false)));
    let axis = rows.parse(session(SessionCmd::Split), None, |a| {
        a.axis = Some("diagonal".to_owned());
    });
    let mode = rows.parse(session(SessionCmd::Split), None, |a| a.mode = Some("maybe".to_owned()));
    assert_eq!(
        axis,
        Err("invalid split axis: diagonal (vertical|horizontal)".to_owned())
    );
    assert_eq!(mode, Err("session.split mode must be on, off or toggle".to_owned()));
}

#[test]
fn every_session_verb_resolves_its_target() {
    let rows = Rows::new();
    let target = Some(rows.first);
    let none = |_: &mut Args| {};
    assert_eq!(
        rows.parse(session(SessionCmd::SplitClose), target, none),
        Ok((RemoteOperation::CloseSplit(rows.first), false))
    );
    assert_eq!(
        rows.parse(session(SessionCmd::Swap), target, none),
        Ok((RemoteOperation::Swap(rows.first), false))
    );
    let rename = RemoteOperation::RenameSession {
        session: rows.first,
        name: "build".to_owned(),
    };
    assert_eq!(
        rows.parse(session(SessionCmd::Rename), target, |a| a.name =
            Some("build".to_owned())),
        Ok((rename, false))
    );
    assert_eq!(
        rows.parse(session(SessionCmd::Rename), target, none),
        Err("session.rename requires a name".to_owned())
    );
    assert_eq!(
        rows.parse(session(SessionCmd::Close), target, none),
        Ok((RemoteOperation::close(rows.first), false))
    );
    let batch_of_one = rows.parse(session(SessionCmd::Close), None, |a| {
        a.targets = Some(vec![uuid_string(rows.first)]);
    });
    assert_eq!(batch_of_one, Ok((RemoteOperation::close(rows.first), false)));
}

/// Upstream's `aTerminateOnAServerRowIsAClose`.
#[test]
fn a_terminate_of_a_server_row_is_a_close() {
    let rows = Rows::new();
    let terminate = session(SessionCmd::Terminate);
    assert!(STRUCTURAL_COMMANDS.contains(&terminate));
    let close = |session, undoable| Ok((RemoteOperation::CloseSession { session, undoable }, false));
    assert_eq!(
        rows.parse(terminate, Some(rows.first), |_| {}),
        close(rows.first, false)
    );
    assert_eq!(
        rows.parse(terminate, None, |a| {
            a.targets = Some(vec![uuid_string(rows.first), uuid_string(rows.second)]);
        }),
        Ok((
            RemoteOperation::CloseSessions {
                sessions: vec![rows.first, rows.second],
                undoable: false
            },
            false
        ))
    );
    assert_eq!(
        rows.parse(terminate, Some(rows.first), |a| a.undoable = Some(true)),
        close(rows.first, true)
    );
    assert_eq!(
        rows.parse(terminate, None, |a| a.targets = Some(Vec::new())),
        Err("session.terminate requires at least one --target".to_owned())
    );
}

#[test]
fn a_close_reaches_a_session_the_catalog_lists_beyond_the_rows() {
    let rows = Rows::new();
    let hidden = Uuid::new_v4();
    let request = Request {
        cmd: session(SessionCmd::Close),
        target: Some(uuid_string(hidden)[..8].to_owned()),
        args: None,
    };
    let view = CatalogView {
        sessions: &[rows.first, hidden],
        catalog: None,
        not_connected: None,
    };
    let parsed = parse(&request, &rows.store, &view);
    assert_eq!(parsed, Ok((RemoteOperation::close(hidden), false)));
}

#[test]
fn a_move_takes_exactly_one_placement() {
    let rows = Rows::new();
    let target = Some(rows.first);
    let moved = |to| {
        Ok((
            RemoteOperation::MoveSession {
                session: rows.first,
                to,
            },
            false,
        ))
    };
    assert_eq!(
        rows.parse(session(SessionCmd::Move), target, |a| a.to = Some("down".to_owned())),
        moved(RemoteSessionPlacement::Step("down".to_owned()))
    );
    assert_eq!(
        rows.parse(session(SessionCmd::Move), target, |a| a.after =
            Some(uuid_string(rows.second))),
        moved(RemoteSessionPlacement::After(rows.second))
    );
    assert_eq!(
        rows.parse(session(SessionCmd::Move), target, |a| a.before =
            Some(uuid_string(rows.second))),
        moved(RemoteSessionPlacement::Before(rows.second))
    );
    assert_eq!(
        rows.parse(session(SessionCmd::Move), target, |a| a.workspace =
            Some(uuid_string(rows.workspace))),
        moved(RemoteSessionPlacement::Workspace(rows.workspace))
    );
    let two = rows.parse(session(SessionCmd::Move), target, |a| {
        a.to = Some("down".to_owned());
        a.workspace = Some(uuid_string(rows.workspace));
    });
    assert_eq!(
        two,
        Err("session.move takes exactly one of --to, a workspace, or --after/--before".to_owned())
    );
    let sideways = rows.parse(session(SessionCmd::Move), target, |a| {
        a.to = Some("sideways".to_owned());
    });
    assert_eq!(sideways, Err("session.move --to must be up|down|top|bottom".to_owned()));
    let both = rows.parse(session(SessionCmd::Move), target, |a| {
        a.after = Some(uuid_string(rows.second));
        a.before = Some(uuid_string(rows.second));
    });
    assert_eq!(both, Err("use either --after or --before, not both".to_owned()));
}

#[test]
fn every_workspace_verb_resolves_its_target() {
    let rows = Rows::new();
    let target = Some(rows.workspace);
    let workspace = |cmd| Command::Workspace(cmd);
    assert_eq!(
        rows.parse(workspace(WorkspaceCmd::New), None, |a| a.name = Some("dev".to_owned())),
        Ok((RemoteOperation::new_workspace(Some("dev".to_owned())), false))
    );
    let rename = RemoteOperation::RenameWorkspace {
        workspace: rows.workspace,
        name: "ops".to_owned(),
    };
    assert_eq!(
        rows.parse(workspace(WorkspaceCmd::Rename), target, |a| a.name =
            Some(" ops ".to_owned())),
        Ok((rename, false))
    );
    assert_eq!(
        rows.parse(workspace(WorkspaceCmd::Rename), target, |a| a.name =
            Some(" ".to_owned())),
        Err("workspace.rename requires a name".to_owned())
    );
    assert_eq!(
        rows.parse(workspace(WorkspaceCmd::Delete), target, |_| {}),
        Ok((RemoteOperation::DeleteWorkspace(rows.workspace), false))
    );
    let moved = RemoteOperation::MoveWorkspace {
        workspace: rows.workspace,
        to: "top".to_owned(),
    };
    assert_eq!(
        rows.parse(workspace(WorkspaceCmd::Move), target, |a| a.to = Some("top".to_owned())),
        Ok((moved, false))
    );
    assert_eq!(
        rows.parse(workspace(WorkspaceCmd::Move), target, |_| {}),
        Err("workspace.move --to must be up|down|top|bottom".to_owned())
    );
}

/// A `--wait` pane is held by nothing on `ngterm-headless`, so a remote window still refuses it by name.
#[test]
fn a_wait_the_server_cannot_hold_is_refused_by_name() {
    let rows = Rows::new();
    let cases: [FieldCase; 2] = [
        (session(SessionCmd::New), "--wait", |a| a.wait = Some(true)),
        (session(SessionCmd::CompanionNew), "--wait", |a| a.wait = Some(true)),
    ];
    for (cmd, field, configure) in cases {
        let parsed = rows.parse(cmd, Some(rows.first), configure);
        assert_eq!(
            parsed,
            Err(format!("{field} is not available in a remote window")),
            "{cmd}"
        );
    }
}

/// What a case does to a request's args.
type ArgsEdit = Box<dyn Fn(&mut Args)>;

fn red_on_name() -> SidebarTint {
    SidebarTint::new(TintColor::Red, TintParts::NAME)
}

fn tinted(a: &mut Args) {
    a.tint = Some("red".to_owned());
    a.tint_on = Some(vec!["name".to_owned()]);
}

/// Upstream's `creationOptionsGoToTheServer`.
#[test]
fn creation_options_go_to_the_server() {
    let rows = Rows::new();
    let named = rows.parse(session(SessionCmd::New), None, |a| {
        a.workspace_name = Some("ops".to_owned());
        a.create_workspace = Some(true);
        tinted(a);
    });
    let companion = rows.parse(session(SessionCmd::CompanionNew), Some(rows.first), tinted);
    let workspace = rows.parse(Command::Workspace(WorkspaceCmd::New), None, |a| {
        a.name = Some("x".to_owned());
        a.collapsed = Some(true);
        tinted(a);
    });
    let shell = RemoteShellOptions {
        tint: Some(red_on_name()),
        ..RemoteShellOptions::default()
    };
    assert_eq!(
        named,
        Ok((
            RemoteOperation::NewSessionInNamedWorkspace {
                name: "ops".to_owned(),
                create: true,
                shell: shell.clone(),
            },
            true
        ))
    );
    assert_eq!(
        companion,
        Ok((
            RemoteOperation::NewCompanion {
                parent: rows.first,
                shell
            },
            true
        ))
    );
    assert_eq!(
        workspace,
        Ok((
            RemoteOperation::NewWorkspace {
                name: Some("x".to_owned()),
                collapsed: true,
                tint: Some(red_on_name()),
            },
            false
        ))
    );
}

/// Upstream's `aContradictoryNewSessionIsRefusedAsLocally`.
#[test]
fn a_contradictory_new_session_is_refused_as_locally() {
    let rows = Rows::new();
    let workspace = uuid_string(rows.workspace);
    let first = uuid_string(rows.first);
    let cases: Vec<(ArgsEdit, String)> = vec![
        (
            Box::new(move |a| {
                a.workspace = Some(workspace.clone());
                a.workspace_name = Some("w".to_owned());
            }),
            "use either --workspace or --workspace-name, not both".to_owned(),
        ),
        (
            Box::new(|a| a.create_workspace = Some(true)),
            "--create-workspace requires --workspace-name".to_owned(),
        ),
        (
            Box::new(move |a| {
                a.after = Some(first.clone());
                a.workspace_name = Some("w".to_owned());
            }),
            "session.new takes --after/--before or a workspace, not both".to_owned(),
        ),
        (
            Box::new(|a| a.tint = Some("mauve".to_owned())),
            format!("invalid tint: mauve ({})", TintValue::valid_values_list()),
        ),
    ];
    for (configure, error) in cases {
        assert_eq!(rows.parse(session(SessionCmd::New), None, |a| configure(a)), Err(error));
    }
}

/// Upstream's `anUndoableCloseAsksTheServerForItsGrace`.
#[test]
fn an_undoable_close_asks_the_server_for_its_grace() {
    let rows = Rows::new();
    let single = rows.parse(session(SessionCmd::Close), Some(rows.first), |a| {
        a.undoable = Some(true);
    });
    assert_eq!(
        single,
        Ok((
            RemoteOperation::CloseSession {
                session: rows.first,
                undoable: true
            },
            false
        ))
    );
    let batch = rows.parse(session(SessionCmd::Close), None, |a| {
        a.targets = Some(vec![uuid_string(rows.first), uuid_string(rows.second)]);
        a.undoable = Some(true);
    });
    assert_eq!(
        batch,
        Ok((
            RemoteOperation::CloseSessions {
                sessions: vec![rows.first, rows.second],
                undoable: true
            },
            false
        ))
    );
}

/// Upstream's `aFlagIsSentAsTheValueTheRowShouldHaveAndAClearAsOne`: the server's own flag decides a toggle when its
/// catalog carries one, else the row's.
#[test]
fn a_flag_is_sent_as_the_value_the_row_should_have_and_a_clear_as_one() {
    let mut rows = Rows::new();
    rows.store.set_flag(true, rows.second);
    let flag = |rows: &Rows, target: Uuid, mode: Option<&str>| {
        rows.parse(session(SessionCmd::Flag), Some(target), |a| {
            a.mode = mode.map(str::to_owned);
        })
    };
    let set = |session: Uuid, on: bool| Ok((RemoteOperation::SetFlag { session, on }, false));
    assert_eq!(flag(&rows, rows.first, None), set(rows.first, true));
    assert_eq!(flag(&rows, rows.second, None), set(rows.second, false));
    assert_eq!(flag(&rows, rows.first, Some("off")), set(rows.first, false));
    assert_eq!(
        flag(&rows, rows.first, Some("clear")),
        Ok((RemoteOperation::ClearFlags, false))
    );
    assert_eq!(
        flag(&rows, rows.first, Some("sideways")),
        Err("invalid flag mode: sideways".to_owned())
    );
    let anchored = rows.parse(session(SessionCmd::Flag), None, |a| {
        a.mode = Some("clear".to_owned());
        a.before = Some(uuid_string(rows.first));
    });
    assert_eq!(
        anchored,
        Err("--before and --after apply only to session.flag move".to_owned())
    );
    let mut catalog = fixture::snapshot(vec![fixture::workspace(
        rows.workspace,
        "w",
        vec![fixture::session_with(rows.first, "a", vec![fixture::pane()])],
    )]);
    catalog.workspaces[0].sessions[0].fields.flagged = Some(true);
    rows.catalog = Some(catalog);
    assert_eq!(flag(&rows, rows.first, None), set(rows.first, false));
    let workspace = rows.parse(Command::Workspace(WorkspaceCmd::Flag), Some(rows.workspace), |_| {});
    assert_eq!(
        workspace,
        Ok((
            RemoteOperation::SetWorkspaceFlag {
                workspace: rows.workspace,
                on: false
            },
            false
        )),
        "every session the server lists in it is flagged"
    );
    assert_eq!(
        rows.parse(Command::Workspace(WorkspaceCmd::Flag), Some(rows.workspace), |a| {
            a.mode = Some("clear".to_owned());
        }),
        Err("invalid workspace flag mode: clear".to_owned())
    );
}

/// Upstream's `aTintIsSentAsParsedLocally`.
#[test]
fn a_tint_is_sent_as_parsed_locally() {
    let rows = Rows::new();
    let set = rows.parse(session(SessionCmd::Tint), Some(rows.first), |a| {
        a.mode = Some("set".to_owned());
        a.tint = Some("Red".to_owned());
        a.tint_on = Some(vec!["name".to_owned()]);
    });
    assert_eq!(
        set,
        Ok((
            RemoteOperation::SetTint {
                session: rows.first,
                update: TintUpdate::Set(TintColor::Red.into(), Some(TintParts::NAME))
            },
            false
        ))
    );
    let clear = rows.parse(Command::Workspace(WorkspaceCmd::Tint), Some(rows.workspace), |a| {
        a.mode = Some("clear".to_owned());
    });
    assert_eq!(
        clear,
        Ok((
            RemoteOperation::SetWorkspaceTint {
                workspace: rows.workspace,
                update: TintUpdate::Clear
            },
            false
        ))
    );
    let refused = rows.parse(session(SessionCmd::Tint), Some(rows.first), |a| {
        a.mode = Some("clear".to_owned());
        a.tint = Some("red".to_owned());
    });
    assert_eq!(
        refused,
        Err("session.tint clear takes no color or placement".to_owned())
    );
}

/// Upstream's `aFlaggedOrderMoveStaysOnThisMac` and its marks against a server predating them.
#[test]
fn a_flagged_order_move_and_marks_on_an_older_server_stay_on_this_machine() {
    let request = |cmd, mode: &str| Request {
        cmd,
        target: None,
        args: Some(Args {
            mode: Some(mode.to_owned()),
            ..Args::default()
        }),
    };
    let flag = session(SessionCmd::Flag);
    assert!(runs_locally(&request(flag, "move"), true));
    assert!(!runs_locally(&request(flag, "on"), true));
    assert!(runs_locally(&request(flag, "on"), false));
    assert!(runs_locally(
        &request(Command::Workspace(WorkspaceCmd::Tint), "clear"),
        false
    ));
    assert!(!runs_locally(&request(session(SessionCmd::Rename), "x"), false));
}

#[test]
fn a_request_carrying_its_own_operation_is_refused_before_anything_is_sent() {
    let rows = Rows::new();
    let cases: [fn(&mut Args); 3] = [
        |a| a.op_id = Some("op-1".to_owned()),
        |a| a.epoch = Some("e1".to_owned()),
        |a| a.panes = Some(vec![uuid_string(Uuid::new_v4())]),
    ];
    for configure in cases {
        let parsed = rows.parse(session(SessionCmd::Rename), Some(rows.first), |a| {
            a.name = Some("x".to_owned());
            configure(a);
        });
        assert_eq!(
            parsed,
            Err("operation receipts are not taken by this ngterm".to_owned())
        );
    }
}

/// Upstream's `aBatchIsOneServerCommand` and `anEmptyBatchIsRefusedRatherThanReadAsTheActiveSession`.
#[test]
fn a_batch_is_one_server_command() {
    let mut rows = Rows::new();
    let other = rows.store.add_workspace("o");
    let targets = Some(vec![
        uuid_string(rows.first),
        uuid_string(rows.second),
        uuid_string(rows.first),
    ]);
    let close = rows.parse(session(SessionCmd::Close), None, |a| a.targets.clone_from(&targets));
    assert_eq!(
        close,
        Ok((
            RemoteOperation::CloseSessions {
                sessions: vec![rows.first, rows.second],
                undoable: false
            },
            false
        ))
    );
    let moved = rows.parse(session(SessionCmd::Move), None, |a| {
        a.targets.clone_from(&targets);
        a.workspace = Some(uuid_string(other));
    });
    assert_eq!(
        moved,
        Ok((
            RemoteOperation::MoveSessions {
                sessions: vec![rows.first, rows.second],
                to: RemoteSessionPlacement::Workspace(other)
            },
            false
        ))
    );
    let stepped = rows.parse(session(SessionCmd::Move), None, |a| {
        a.targets.clone_from(&targets);
        a.to = Some("up".to_owned());
    });
    assert_eq!(stepped, Err("session.move --to takes one session".to_owned()));
    let lone = rows.parse(session(SessionCmd::Close), None, |a| {
        a.targets = Some(vec![uuid_string(rows.second)]);
    });
    assert_eq!(lone, Ok((RemoteOperation::close(rows.second), false)));
    let empty_close = rows.parse(session(SessionCmd::Close), None, |a| a.targets = Some(Vec::new()));
    assert_eq!(
        empty_close,
        Err("session.close requires at least one --target".to_owned())
    );
    let empty_move = rows.parse(session(SessionCmd::Move), None, |a| {
        a.targets = Some(Vec::new());
        a.workspace = Some(uuid_string(other));
    });
    assert_eq!(
        empty_move,
        Err("session.move requires at least one --target".to_owned())
    );
}

#[test]
fn an_unknown_target_is_refused_with_the_resolvers_error() {
    let rows = Rows::new();
    let request = Request {
        cmd: session(SessionCmd::Rename),
        target: Some("zzzz".to_owned()),
        args: Some(Args {
            name: Some("x".to_owned()),
            ..Args::default()
        }),
    };
    assert_eq!(
        parse(
            &request,
            &rows.store,
            &CatalogView {
                sessions: &[],
                catalog: None,
                not_connected: None,
            }
        ),
        Err("no such session: zzzz".to_owned())
    );
}

#[test]
fn a_command_outside_the_structural_set_is_not_sent() {
    let rows = Rows::new();
    let parsed = rows.parse(session(SessionCmd::Focus), Some(rows.first), |_| {});
    assert_eq!(
        parsed,
        Err("session.focus is not sent to a remote window's server".to_owned())
    );
}

#[test]
fn a_new_session_after_an_anchor_and_commands_outside_the_set_are_read() {
    let rows = Rows::new();
    let after = rows.parse(session(SessionCmd::New), None, |a| {
        a.after = Some(uuid_string(rows.first));
    });
    let operation = RemoteOperation::NewSession {
        workspace: rows.workspace,
        anchor: Some(RemoteSessionPlacement::After(rows.first)),
        shell: RemoteShellOptions::default(),
    };
    assert_eq!(after, Ok((operation, true)));
    let list = rows.parse(Command::Workspace(WorkspaceCmd::Select), None, |_| {});
    assert_eq!(
        list,
        Err("workspace.select is not sent to a remote window's server".to_owned())
    );
    let tree = rows.parse(Command::Tree, None, |_| {});
    assert_eq!(tree, Err("tree is not sent to a remote window's server".to_owned()));
}

/// Upstream's `sessionCompanionPage` and `sessionPage` cases: the page's own checks, a server path as it came, `--follow`.
#[test]
fn a_page_row_request_is_a_new_page_on_the_server_after_its_own_checks() {
    let rows = Rows::new();
    let parsed = rows.parse(session(SessionCmd::Page), Some(rows.second), |a| {
        a.url = Some("https://example.com/".to_owned());
        a.follow = Some(true);
    });
    let (operation, select) = parsed.unwrap();
    assert!(select, "--follow selects the row it makes");
    let RemoteOperation::NewPage {
        anchor,
        companion,
        page,
    } = operation
    else {
        panic!("{operation:?}");
    };
    assert_eq!((anchor, companion), (rows.second, false));
    assert_eq!(
        page.source,
        crate::html::HtmlSource::Url(url::Url::parse("https://example.com/").unwrap())
    );

    let file = rows.parse(session(SessionCmd::CompanionPage), None, |a| {
        a.html = Some("/srv/r.html".to_owned());
    });
    let (operation, select) = file.unwrap();
    assert!(!select);
    assert!(
        matches!(&operation, RemoteOperation::NewPage { anchor, companion: true, page }
            if *anchor == rows.first && matches!(&page.source, crate::html::HtmlSource::File { path, .. } if path == "/srv/r.html")),
        "{operation:?}"
    );
    let program = rows.parse(session(SessionCmd::CompanionPage), None, |a| {
        a.command = Some("top".to_owned());
    });
    assert_eq!(
        program.unwrap_err(),
        "a page companion needs --html, --url or --markdown"
    );
    let unknown = rows.parse(session(SessionCmd::Page), Some(Uuid::from_u128(9)), |a| {
        a.url = Some("https://example.com/".to_owned());
    });
    assert!(unknown.is_err());
}

/// Upstream's `aCompanionMoveGoesToTheServerWithTheCallersIndex`: a control caller's index is the server's already.
#[test]
fn a_companion_move_goes_to_the_server_with_the_callers_index() {
    let mut rows = Rows::new();
    let companion = rows
        .store
        .add_companion(rows.first, crate::model::CompanionOptions::default(), "/home/u")
        .unwrap();
    let prefix = uuid_string(rows.second)[..8].to_owned();
    let parsed = rows.parse(session(SessionCmd::CompanionMove), Some(companion), |a| {
        a.parent = Some(prefix);
        a.index = Some(3);
    });
    let operation = RemoteOperation::MoveCompanion {
        session: companion,
        parent: rows.second,
        index: Some(3),
    };
    assert_eq!(parsed, Ok((operation, false)));
}

/// Upstream's `aCompanionMoveKeepsTheLocalRefusals`.
#[test]
fn a_companion_move_keeps_the_local_refusals() {
    let mut rows = Rows::new();
    let companion = rows
        .store
        .add_companion(rows.first, crate::model::CompanionOptions::default(), "/home/u")
        .unwrap();
    let second = uuid_string(rows.second);
    let refusal = |target, configure: &dyn Fn(&mut Args)| {
        rows.parse(session(SessionCmd::CompanionMove), Some(target), configure)
            .unwrap_err()
    };
    assert_eq!(refusal(companion, &|_| {}), "session.companion.move needs a parent");
    assert_eq!(
        refusal(companion, &|a| {
            a.parent = Some(second.clone());
            a.index = Some(-1);
        }),
        "index must be 0 or more"
    );
    assert_eq!(
        refusal(companion, &|a| a.parent = Some(uuid_string(companion))),
        "the new parent must be a top-level session"
    );
    assert_eq!(
        refusal(rows.first, &|a| a.parent = Some(uuid_string(rows.first))),
        "a session cannot move under itself"
    );
    assert!(!refusal(companion, &|a| a.parent = Some(uuid_string(Uuid::new_v4()))).is_empty());
}

/// Upstream's `aTopLevelSessionMoveIsAnOperation`.
#[test]
fn a_top_level_session_move_is_an_operation() {
    let rows = Rows::new();
    let second = uuid_string(rows.second);
    let parsed = rows.parse(session(SessionCmd::CompanionMove), Some(rows.first), |a| {
        a.parent = Some(second);
    });
    let operation = RemoteOperation::MoveCompanion {
        session: rows.first,
        parent: rows.second,
        index: None,
    };
    assert_eq!(parsed, Ok((operation, false)));
}

/// Upstream's `aCompanionPromotionGoesToTheServerWithItsAnchor`: checked here, then sent with the anchor or workspace.
#[test]
fn a_companion_promotion_goes_to_the_server_with_its_anchor() {
    let mut rows = Rows::new();
    let companion = rows
        .store
        .add_companion(rows.first, crate::model::CompanionOptions::default(), "/home/u")
        .unwrap();
    let promote = |rows: &Rows, target, configure: &dyn Fn(&mut Args)| {
        rows.parse(session(SessionCmd::CompanionPromote), Some(target), configure)
    };
    let operation = |to| Ok((RemoteOperation::PromoteCompanion { session: companion, to }, false));
    let prefix = uuid_string(rows.second)[..8].to_owned();
    assert_eq!(promote(&rows, companion, &|_| {}), operation(None));
    assert_eq!(
        promote(&rows, companion, &|a| a.after = Some(prefix.clone())),
        operation(Some(RemoteSessionPlacement::After(rows.second)))
    );
    assert_eq!(
        promote(&rows, companion, &|a| a.before = Some(uuid_string(rows.first))),
        operation(Some(RemoteSessionPlacement::Before(rows.first)))
    );
    assert_eq!(
        promote(&rows, companion, &|a| a.workspace = Some(uuid_string(rows.workspace))),
        operation(Some(RemoteSessionPlacement::Workspace(rows.workspace)))
    );
    assert_eq!(promote(&rows, rows.first, &|_| {}).unwrap_err(), "not a companion");
    assert_eq!(
        promote(&rows, companion, &|a| a.after = Some(uuid_string(companion))).unwrap_err(),
        "a session cannot be placed beside itself"
    );
    assert_eq!(
        promote(&rows, companion, &|a| a.parent = Some(uuid_string(rows.first))).unwrap_err(),
        "session.companion.promote takes no --parent, --index or --to"
    );
}
