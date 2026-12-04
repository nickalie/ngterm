//! A control request read as a remote window's operation (upstream's `RemoteOperation+Request.swift`): its targets
//! resolve in the remote window's rows, and a field the server cannot be asked for from here is refused by name rather
//! than dropped.

use ngterm_proto::command::{SessionCmd, WorkspaceCmd};
use ngterm_proto::{Args, Command, Request};
use uuid::Uuid;

use super::operation::{RemoteOperation, RemotePageOptions, RemoteSessionPlacement, RemoteShellOptions};
use crate::catalog::frames::CatalogSnapshot;
use crate::commands::ToggleMode;
use crate::commands::companion_page::{self, PageRowKind};
use crate::commands::tint::{creation_tint, tint_update};
use crate::dispatch::OPERATION_RECEIPTS_ERROR;
use crate::error::Noun;
use crate::model::{AppStore, ROOT_REFUSAL, ReorderDirection, SplitAxis};
use crate::resolve::{ACTIVE, resolve_id, session_ids, trimmed};

/// The commands a remote window sends to its server instead of running on this machine (upstream's
/// `structuralCommands`).
pub(crate) const STRUCTURAL_COMMANDS: [Command; 23] = [
    Command::Session(SessionCmd::New),
    Command::Session(SessionCmd::Duplicate),
    Command::Session(SessionCmd::CompanionNew),
    Command::Session(SessionCmd::CompanionPage),
    Command::Session(SessionCmd::Page),
    Command::Session(SessionCmd::Split),
    Command::Session(SessionCmd::SplitClose),
    Command::Session(SessionCmd::Swap),
    Command::Session(SessionCmd::Rename),
    Command::Session(SessionCmd::Close),
    Command::Session(SessionCmd::Terminate),
    Command::Session(SessionCmd::Move),
    Command::Session(SessionCmd::CompanionMove),
    Command::Session(SessionCmd::CompanionPromote),
    Command::Session(SessionCmd::Scratch),
    Command::Workspace(WorkspaceCmd::New),
    Command::Workspace(WorkspaceCmd::Rename),
    Command::Workspace(WorkspaceCmd::Delete),
    Command::Workspace(WorkspaceCmd::Move),
    Command::Session(SessionCmd::Flag),
    Command::Session(SessionCmd::Tint),
    Command::Workspace(WorkspaceCmd::Flag),
    Command::Workspace(WorkspaceCmd::Tint),
];

/// The commands that set flag and tint, which only a server carrying them in its catalog keeps (upstream's
/// `markCommands`).
const MARK_COMMANDS: [Command; 4] = [
    Command::Session(SessionCmd::Flag),
    Command::Session(SessionCmd::Tint),
    Command::Workspace(WorkspaceCmd::Flag),
    Command::Workspace(WorkspaceCmd::Tint),
];

/// Whether a structural command still runs on this machine in a remote window whose server keeps flags when
/// `owns_flags` (upstream's `runsLocally`): a flagged order, which is each machine's own, and flag or tint against a
/// server that does not keep them.
pub(crate) fn runs_locally(request: &Request, owns_flags: bool) -> bool {
    if !MARK_COMMANDS.contains(&request.cmd) {
        return false;
    }
    let mode = request.args.as_ref().and_then(|args| args.mode.as_deref());
    request.cmd == Command::Session(SessionCmd::Flag) && mode == Some("move") || !owns_flags
}

/// What a request reads the server's catalog for: its sessions, which a close reaches, and the flags it keeps.
pub(crate) struct CatalogView<'a> {
    pub(crate) sessions: &'a [Uuid],
    pub(crate) catalog: Option<&'a CatalogSnapshot>,
}

/// A request read as an operation, with whether its created row is selected once the window shows it; the refusal
/// to answer with otherwise.
pub(crate) type Parsed = Result<(RemoteOperation, bool), String>;

/// Reads `request` against the remote window `store` and what its server's catalog holds.
pub(crate) fn parse(request: &Request, store: &AppStore, view: &CatalogView<'_>) -> Parsed {
    let default = Args::default();
    let args = request.args.as_ref().unwrap_or(&default);
    // the caller's own id and epoch would be replaced by this window's, running what its epoch might refuse
    if args.op_id.is_some() || args.epoch.is_some() || args.panes.is_some() || args.scratch.is_some() {
        return Err(OPERATION_RECEIPTS_ERROR.to_owned());
    }
    if let Some(field) = unsupported_field(request.cmd, args) {
        return Err(format!("{field} is not available in a remote window"));
    }
    let target = request.target.as_deref();
    match request.cmd {
        Command::Session(cmd) => parse_session(cmd, target, args, store, view),
        Command::Workspace(cmd) => parse_workspace(cmd, target, args, store, view),
        cmd => Err(format!("{cmd} is not sent to a remote window's server")),
    }
}

fn parse_session(
    cmd: SessionCmd,
    target: Option<&str>,
    args: &Args,
    store: &AppStore,
    view: &CatalogView<'_>,
) -> Parsed {
    let select = args.no_select != Some(true);
    let mut shell = RemoteShellOptions {
        name: args.name.clone(),
        cwd: args.cwd.clone(),
        command: args.command.clone(),
        tint: None,
    };
    if matches!(cmd, SessionCmd::New | SessionCmd::CompanionNew) {
        shell.tint = creation_tint(args).map_err(|error| error.to_string())?;
    }
    match cmd {
        SessionCmd::New => new_session(args, store, shell, select),
        SessionCmd::Duplicate => {
            let id = session(target, store)?;
            Ok((super::gestures::duplicate(store, id).ok_or("no such session")?, true))
        }
        SessionCmd::CompanionNew => {
            if args.workspace.is_some() || args.after.is_some() || args.before.is_some() {
                return Err("a companion takes no workspace or placement: it lands under its parent".to_owned());
            }
            let parent = session(target, store)?;
            Ok((RemoteOperation::NewCompanion { parent, shell }, select))
        }
        SessionCmd::CompanionPage => new_page(target, args, store, PageRowKind::Companion),
        SessionCmd::Page => new_page(target, args, store, PageRowKind::Session),
        SessionCmd::Split => split(target, args, store),
        SessionCmd::Scratch => scratch(target, args, store),
        SessionCmd::SplitClose => Ok((RemoteOperation::CloseSplit(session(target, store)?), false)),
        SessionCmd::Swap => Ok((RemoteOperation::Swap(session(target, store)?), false)),
        SessionCmd::Rename => {
            let name = args.name.clone().ok_or("session.rename requires a name")?;
            let session = session(target, store)?;
            Ok((RemoteOperation::RenameSession { session, name }, false))
        }
        SessionCmd::Close | SessionCmd::Terminate => close(cmd, target, args, store, view.sessions),
        SessionCmd::Move => {
            if args.targets.as_ref().is_some_and(Vec::is_empty) {
                return Err("session.move requires at least one --target".to_owned());
            }
            let ids = match args.targets.as_deref() {
                Some(targets) if targets.len() > 1 => sessions(targets, store, &session_ids(store))?,
                _ => vec![session(Some(single_target(target, args)), store)?],
            };
            Ok((move_sessions(ids, args, store)?, false))
        }
        SessionCmd::CompanionMove => move_companion(target, args, store),
        SessionCmd::CompanionPromote => promote_companion(target, args, store),
        SessionCmd::Flag => flag(target, args, store, view.catalog),
        SessionCmd::Tint => {
            let update = tint_update(args, "session.tint").map_err(|error| error.to_string())?;
            let session = session(target, store)?;
            Ok((RemoteOperation::SetTint { session, update }, false))
        }
        cmd => Err(format!(
            "{} is not sent to a remote window's server",
            Command::Session(cmd)
        )),
    }
}

fn new_session(args: &Args, store: &AppStore, shell: RemoteShellOptions, select: bool) -> Parsed {
    if args.after.is_some() && args.before.is_some() {
        return Err("use either --after or --before, not both".to_owned());
    }
    let anchored = args.after.is_some() || args.before.is_some();
    if anchored && (args.workspace.is_some() || args.workspace_name.is_some()) {
        return Err("session.new takes --after/--before or a workspace, not both".to_owned());
    }
    if args.workspace.is_some() && args.workspace_name.is_some() {
        return Err("use either --workspace or --workspace-name, not both".to_owned());
    }
    let create = args.create_workspace == Some(true);
    if create && args.workspace_name.is_none() {
        return Err("--create-workspace requires --workspace-name".to_owned());
    }
    if let Some(name) = args.workspace_name.clone() {
        return Ok((
            RemoteOperation::NewSessionInNamedWorkspace { name, create, shell },
            select,
        ));
    }
    let Some(anchor) = args.after.as_deref().or(args.before.as_deref()) else {
        let workspace = workspace(args.workspace.as_deref(), store)?;
        return Ok((
            RemoteOperation::NewSession {
                workspace,
                anchor: None,
                shell,
            },
            select,
        ));
    };
    let id = session(Some(anchor), store)?;
    let workspace = workspace_of(store, id)?;
    let anchor = Some(if args.after.is_some() {
        RemoteSessionPlacement::After(id)
    } else {
        RemoteSessionPlacement::Before(id)
    });
    Ok((
        RemoteOperation::NewSession {
            workspace,
            anchor,
            shell,
        },
        select,
    ))
}

/// A page row the server makes (upstream's `sessionCompanionPage` and `sessionPage` arms): the page's own checks, a
/// file page's path left to the server's rules, then the anchor row.
fn new_page(target: Option<&str>, args: &Args, store: &AppStore, kind: PageRowKind) -> Parsed {
    let opening = companion_page::server_page(args, kind).map_err(|error| error.to_string())?;
    let anchor = session(target, store)?;
    let page = RemotePageOptions {
        source: opening.source,
        flags: opening.flags,
        background_color: opening.background_color,
    };
    let operation = RemoteOperation::NewPage {
        anchor,
        companion: kind == PageRowKind::Companion,
        page,
    };
    Ok((operation, opening.follow))
}

fn split(target: Option<&str>, args: &Args, store: &AppStore) -> Parsed {
    if let Some(axis) = args.axis.as_deref()
        && SplitAxis::from_wire(axis).is_none()
    {
        return Err(format!("invalid split axis: {axis} (vertical|horizontal)"));
    }
    let mode = ToggleMode::parse(args.mode.as_deref()).ok_or("session.split mode must be on, off or toggle")?;
    let id = session(target, store)?;
    let shown = mode.desired_value(store.session(id).is_some_and(|row| row.split.shown));
    let operation = RemoteOperation::SetSplit {
        session: id,
        shown,
        axis: args.axis.clone(),
    };
    Ok((operation, false))
}

fn scratch(target: Option<&str>, args: &Args, store: &AppStore) -> Parsed {
    let mode = ToggleMode::parse(args.mode.as_deref())
        .ok_or_else(|| format!("invalid scratch mode: {}", args.mode.as_deref().unwrap_or("toggle")))?;
    let id = session(target, store)?;
    let shown = mode.desired_value(store.session(id).is_some_and(|row| row.scratch_active));
    let command = args.command.clone().filter(|command| shown && !command.is_empty());
    let operation = RemoteOperation::SetScratch {
        session: id,
        shown,
        command,
    };
    Ok((operation, shown && args.follow == Some(true)))
}

/// Places `ids` as one server command, or as the single-row move a lone target always was.
fn move_sessions(ids: Vec<Uuid>, args: &Args, store: &AppStore) -> Result<RemoteOperation, String> {
    if args.after.is_some() && args.before.is_some() {
        return Err("use either --after or --before, not both".to_owned());
    }
    let anchored = args.after.is_some() || args.before.is_some();
    let placements = [anchored, args.to.is_some(), args.workspace.is_some()];
    if placements.iter().filter(|placed| **placed).count() != 1 {
        return Err("session.move takes exactly one of --to, a workspace, or --after/--before".to_owned());
    }
    let to = if let Some(anchor) = args.after.as_deref().or(args.before.as_deref()) {
        let anchor = session(Some(anchor), store)?;
        if args.after.is_some() {
            RemoteSessionPlacement::After(anchor)
        } else {
            RemoteSessionPlacement::Before(anchor)
        }
    } else if let Some(to) = args.to.as_deref() {
        ReorderDirection::from_wire(to).ok_or("session.move --to must be up|down|top|bottom")?;
        if ids.len() > 1 {
            return Err("session.move --to takes one session".to_owned());
        }
        RemoteSessionPlacement::Step(to.to_owned())
    } else {
        RemoteSessionPlacement::Workspace(workspace(args.workspace.as_deref(), store)?)
    };
    Ok(match ids.as_slice() {
        [session] => RemoteOperation::MoveSession { session: *session, to },
        _ => RemoteOperation::MoveSessions { sessions: ids, to },
    })
}

/// A companion moved under another parent of the window (upstream's `RemoteOperation.moveCompanion(_:in:)`): the
/// index is already the server's, a control caller addressing the server's group.
fn move_companion(target: Option<&str>, args: &Args, store: &AppStore) -> Parsed {
    let movement = crate::commands::companions::companion_move_arguments(args).map_err(|error| error.to_string())?;
    let session = session(target, store)?;
    let parent = session_of(&movement.parent, store)?;
    store
        .can_move_companion(session, parent)
        .map_err(|refusal| refusal.message().to_owned())?;
    let operation = RemoteOperation::MoveCompanion {
        session,
        parent,
        index: movement.index,
    };
    Ok((operation, false))
}

/// A companion made a top-level session (upstream's `RemoteOperation.promoteCompanion(_:in:)`): checked here, then
/// sent with the anchor or workspace the server places it by.
fn promote_companion(target: Option<&str>, args: &Args, store: &AppStore) -> Parsed {
    use crate::commands::companions::ControlPromotion;
    use crate::model::CompanionPromotion;
    let placement =
        crate::commands::companions::companion_promote_arguments(args).map_err(|error| error.to_string())?;
    let session = session(target, store)?;
    let (local, to) = match placement {
        ControlPromotion::AfterOwnGroup => (CompanionPromotion::AfterOwnGroup, None),
        ControlPromotion::Workspace(target) => {
            let workspace = workspace(Some(&target), store)?;
            (
                CompanionPromotion::Workspace(workspace, None),
                Some(RemoteSessionPlacement::Workspace(workspace)),
            )
        }
        ControlPromotion::Beside(anchor, after) => {
            let anchor = session_of(&anchor, store)?;
            let to = if after {
                RemoteSessionPlacement::After(anchor)
            } else {
                RemoteSessionPlacement::Before(anchor)
            };
            (CompanionPromotion::Beside(anchor, after), Some(to))
        }
    };
    store
        .can_promote_companion(session, local)
        .map_err(|refusal| refusal.message().to_owned())?;
    Ok((RemoteOperation::PromoteCompanion { session, to }, false))
}

/// A close ends the session on the server, so it reaches every session the catalog lists; several targets close as
/// one server command.
fn close(cmd: SessionCmd, target: Option<&str>, args: &Args, store: &AppStore, catalog: &[Uuid]) -> Parsed {
    if args.targets.as_ref().is_some_and(Vec::is_empty) {
        return Err(format!("{} requires at least one --target", Command::Session(cmd)));
    }
    let undoable = args.undoable == Some(true);
    let operation = match args.targets.as_deref() {
        Some(targets) if targets.len() > 1 => RemoteOperation::CloseSessions {
            sessions: sessions(targets, store, catalog)?,
            undoable,
        },
        _ => {
            let target = single_target(target, args);
            let session =
                resolve_id(Noun::Session, target, catalog, store.selected_session_id()).map_err(|e| e.to_string())?;
            RemoteOperation::CloseSession { session, undoable }
        }
    };
    Ok((operation, false))
}

/// `session.flag` sends `on` or `off` decided against the server's own flag, never `toggle`, so a second writer racing
/// this one cannot invert it twice.
fn flag(target: Option<&str>, args: &Args, store: &AppStore, catalog: Option<&CatalogSnapshot>) -> Parsed {
    let mode = args.mode.as_deref().unwrap_or("toggle");
    crate::commands::metadata::flag_move(args).map_err(|error| error.to_string())?;
    if mode == "clear" {
        return Ok((RemoteOperation::ClearFlags, false));
    }
    let session = session(target, store)?;
    let toggle = ToggleMode::parse(Some(mode)).ok_or_else(|| format!("invalid flag mode: {mode}"))?;
    let on = toggle.desired_value(flagged(store, catalog, session));
    Ok((RemoteOperation::SetFlag { session, on }, false))
}

/// Whether session `id` is flagged: the server's flag, else the row's when the server sends none.
pub(super) fn flagged(store: &AppStore, catalog: Option<&CatalogSnapshot>, id: Uuid) -> bool {
    catalog
        .and_then(|catalog| catalog.session(id))
        .and_then(|entry| entry.fields.flagged)
        .unwrap_or_else(|| store.session(id).is_some_and(|row| row.flagged))
}

fn parse_workspace(
    cmd: WorkspaceCmd,
    target: Option<&str>,
    args: &Args,
    store: &AppStore,
    view: &CatalogView<'_>,
) -> Parsed {
    let operation = match cmd {
        WorkspaceCmd::New => RemoteOperation::NewWorkspace {
            name: args.name.clone(),
            collapsed: args.collapsed == Some(true),
            tint: creation_tint(args).map_err(|error| error.to_string())?,
        },
        WorkspaceCmd::Flag => {
            let toggle = crate::commands::workspace::flag_mode(args).map_err(|error| error.to_string())?;
            let workspace = workspace(target, store)?;
            let on = toggle.desired_value(view.catalog.is_some_and(|catalog| catalog.all_flagged(workspace)));
            RemoteOperation::SetWorkspaceFlag { workspace, on }
        }
        WorkspaceCmd::Tint => RemoteOperation::SetWorkspaceTint {
            update: tint_update(args, "workspace.tint").map_err(|error| error.to_string())?,
            workspace: named_workspace(target, store)?,
        },
        WorkspaceCmd::Rename => {
            let name = trimmed(args.name.as_deref()).ok_or("workspace.rename requires a name")?;
            RemoteOperation::RenameWorkspace {
                workspace: named_workspace(target, store)?,
                name: name.to_owned(),
            }
        }
        WorkspaceCmd::Delete => RemoteOperation::DeleteWorkspace(named_workspace(target, store)?),
        WorkspaceCmd::Move => {
            let to = args
                .to
                .as_deref()
                .filter(|to| ReorderDirection::from_wire(to).is_some())
                .ok_or("workspace.move --to must be up|down|top|bottom")?;
            RemoteOperation::MoveWorkspace {
                workspace: named_workspace(target, store)?,
                to: to.to_owned(),
            }
        }
        cmd => {
            return Err(format!(
                "{} is not sent to a remote window's server",
                Command::Workspace(cmd)
            ));
        }
    };
    Ok((operation, false))
}

/// The options a remote window cannot pass to its server yet: a `--wait` pane, which `ngterm-headless` refuses.
fn unsupported_field(cmd: Command, args: &Args) -> Option<&'static str> {
    let waits = matches!(cmd, Command::Session(SessionCmd::New | SessionCmd::CompanionNew)) && args.wait == Some(true);
    waits.then_some("--wait")
}

/// The request's one target, from a one-element `targets` or `target`.
fn single_target<'a>(target: Option<&'a str>, args: &'a Args) -> &'a str {
    args.targets
        .as_deref()
        .and_then(<[String]>::first)
        .map_or_else(|| target.unwrap_or(ACTIVE), String::as_str)
}

/// Batch targets resolved in order, without repeats; one that does not resolve refuses the batch.
fn sessions(targets: &[String], store: &AppStore, candidates: &[Uuid]) -> Result<Vec<Uuid>, String> {
    let mut ids = Vec::new();
    for target in targets {
        let id =
            resolve_id(Noun::Session, target, candidates, store.selected_session_id()).map_err(|e| e.to_string())?;
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    Ok(ids)
}

fn session(target: Option<&str>, store: &AppStore) -> Result<Uuid, String> {
    session_of(target.unwrap_or(ACTIVE), store)
}

fn session_of(target: &str, store: &AppStore) -> Result<Uuid, String> {
    resolve_id(Noun::Session, target, &session_ids(store), store.selected_session_id()).map_err(|e| e.to_string())
}

/// A workspace target in the mirrored tree, `root` naming the origin's top-level sessions its catalog marks.
fn workspace(target: Option<&str>, store: &AppStore) -> Result<Uuid, String> {
    crate::commands::session::workspace_in(store, target.unwrap_or(ACTIVE)).map_err(|e| e.to_string())
}

/// [`workspace`] for a workspace-only command, refusing the root before anything is forwarded.
fn named_workspace(target: Option<&str>, store: &AppStore) -> Result<Uuid, String> {
    let id = workspace(target, store)?;
    if store.is_root_workspace(id) {
        return Err(ROOT_REFUSAL.to_owned());
    }
    Ok(id)
}

fn workspace_of(store: &AppStore, session: Uuid) -> Result<Uuid, String> {
    store
        .session_location(session)
        .map(|location| location.workspace)
        .ok_or_else(|| "no such session".to_owned())
}

#[cfg(test)]
#[path = "request_tests.rs"]
mod tests;
