//! The commands a remote window sends to its server or refuses (upstream's `ControlServer+RemoteActions.swift`
//! `remoteRoute`): a command that makes, changes or ends a row there goes to the server under an operation id, as the
//! next catalog frame would overwrite any change made to this machine's copy. A command that makes a shell or a row on
//! this machine is refused with upstream's local-only refusal.

use ngterm_proto::command::{LiveCmd, RecentCmd, SessionCmd, WorkspaceCmd};
use ngterm_proto::{Command, Request};
use uuid::Uuid;

use crate::Core;
use crate::dispatch::Dispatched;
use crate::error::ControlError;
use crate::error::Noun;
use crate::remote::catalog::RemoteOperation;
use crate::remote::catalog::request::{self, STRUCTURAL_COMMANDS};
use crate::remote::frames;
use crate::resolve::{ACTIVE, Resolver, TargetResolution, resolution_error, resolve, session_ids, trimmed};

/// The commands that make shells or rows on this machine, which a remote window shows only from its server
/// (upstream's `localOnlyCommands`).
const LOCAL_ONLY_COMMANDS: [Command; 6] = [
    Command::Session(SessionCmd::CompanionDuplicate),
    Command::Session(SessionCmd::RemoteNew),
    Command::Session(SessionCmd::CompanionConvert),
    Command::Live(LiveCmd::Attach),
    Command::Live(LiveCmd::AttachGroup),
    Command::Recent(RecentCmd::Open),
];

/// The commands that read or change a Recent Closed list, which a server window's server keeps for itself.
const HISTORY_COMMANDS: [Command; 4] = [
    Command::Recent(RecentCmd::List),
    Command::Recent(RecentCmd::Clear),
    Command::Recent(RecentCmd::Open),
    Command::Session(SessionCmd::Undo),
];

/// Where a request on a remote window's rows goes.
pub(crate) enum Route {
    /// To the window's server.
    Send {
        window: Uuid,
        operation: crate::remote::catalog::RemoteOperation,
        select: bool,
    },
    /// `recent.list` or `recent.clear` naming the window with `--window`: its server's list.
    Recent {
        window: Uuid,
        clear: bool,
    },
    /// `session.overlay.result --page` of a page a remote window made on its server, which holds its outcome.
    PageResult {
        host: String,
        page: Uuid,
    },
    Refused(ControlError),
}

/// Where `request` goes when it would act on a remote window's rows; `None` for any other command or window, and for
/// a target that does not resolve, whose own dispatch names the error.
pub(crate) fn route(core: &Core, request: &Request) -> Option<Route> {
    let cmd = request.cmd;
    if let Some(route) = history_route(core, request) {
        return Some(route);
    }
    if matches!(cmd, Command::Session(SessionCmd::Close | SessionCmd::Terminate))
        && let Some(target) = close_target(request)
    {
        return close_route(core, request, target);
    }
    if cmd == Command::Session(SessionCmd::OverlayClose)
        && let Some(route) = page_row_close_route(core, request)
    {
        return Some(route);
    }
    if cmd == Command::Session(SessionCmd::OverlayResult)
        && let Some(route) = page_result_route(core, request)
    {
        return Some(route);
    }
    let structural = STRUCTURAL_COMMANDS.contains(&cmd);
    if !structural && !LOCAL_ONLY_COMMANDS.contains(&cmd) {
        return None;
    }
    let window = routed_window(core, request)?;
    if !core.library().is_remote_window(window) || request::runs_locally(request, core.owns_flags(window)) {
        return None;
    }
    if !structural {
        return Some(Route::Refused(ControlError::rejected(format!(
            "{cmd} is not available in a remote window"
        ))));
    }
    send_route(core, request, window)
}

/// `recent.*` and `session.undo` naming a remote window with `--window` (upstream's `historyRoute`): its server keeps
/// its own history. Without `--window` they stay this machine's.
fn history_route(core: &Core, request: &Request) -> Option<Route> {
    if !HISTORY_COMMANDS.contains(&request.cmd) {
        return None;
    }
    let named = trimmed(request.args.as_ref().and_then(|args| args.window.as_deref()))?;
    let window = Resolver::new(core.library())
        .placement_window(Some(named))
        .ok()
        .flatten()
        .filter(|window| core.library().is_remote_window(*window))?;
    let operation = match request.cmd {
        Command::Recent(RecentCmd::List) => return Some(Route::Recent { window, clear: false }),
        Command::Recent(RecentCmd::Clear) => return Some(Route::Recent { window, clear: true }),
        Command::Session(SessionCmd::Undo) => match trimmed(request.target.as_deref()) {
            Some(id) => RemoteOperation::UndoClose(id.to_owned()),
            None => {
                return Some(Route::Refused(ControlError::rejected(super::recent::UNDO_NEEDS_TARGET)));
            }
        },
        _ => RemoteOperation::ReopenRecent(request.target.clone()),
    };
    Some(Route::Send {
        window,
        operation,
        select: false,
    })
}

/// A server page row's session-wide close (upstream's `pageRowCloseRoute`): the row closes on its server, as its page's
/// own close does; a page row attached from another machine keeps the local close, which ends only this view.
fn page_row_close_route(core: &Core, request: &Request) -> Option<Route> {
    let args = request.args.as_ref();
    if args.is_some_and(|args| args.pane.is_some()) {
        return None;
    }
    let window = args.and_then(|args| args.window.as_deref());
    let target = Resolver::new(core.library())
        .session(request.target.as_deref(), window)
        .ok()?;
    core.library().store(target.window)?.catalog_page_row(target.session)?;
    let operation = RemoteOperation::close(target.session);
    Some(Route::Send {
        window: target.window,
        operation,
        select: false,
    })
}

/// The outcome read of a page a remote window made on its server (upstream's `pageResult` route), when this machine
/// holds no outcome of its own for it.
fn page_result_route(core: &Core, request: &Request) -> Option<Route> {
    let page = request
        .args
        .as_ref()
        .and_then(|args| args.page.as_deref())
        .and_then(frames::parse_uuid)?;
    if core.holds_page_outcome(page) {
        return None;
    }
    let host = core.remote.viewer.forwarded_pages.get(&page)?.clone();
    Some(Route::PageResult { host, page })
}

/// A close's id or prefix, `None` for `active`.
fn close_target(request: &Request) -> Option<&str> {
    let args = request.args.as_ref();
    let first = args
        .and_then(|args| args.targets.as_ref())
        .and_then(|targets| targets.first());
    first
        .map(String::as_str)
        .or(request.target.as_deref())
        .filter(|target| !target.eq_ignore_ascii_case(ACTIVE))
}

/// A close by id (upstream's `closeRoute`), resolved once over local rows and remote windows' whole catalogs, so a
/// detached row is reachable and a prefix it shares with a row elsewhere stays ambiguous. A `--window` that does not
/// resolve is left to the local dispatch's error.
fn close_route(core: &Core, request: &Request, target: &str) -> Option<Route> {
    let library = core.library();
    let scope = match trimmed(request.args.as_ref().and_then(|args| args.window.as_deref())) {
        Some(window) => Some(Resolver::new(library).placement_window(Some(window)).ok().flatten()?),
        None => None,
    };
    let mut candidates: Vec<(Uuid, Uuid)> = Vec::new();
    for window in library.open_ids() {
        if scope.is_some_and(|scope| scope != window) {
            continue;
        }
        let ids = if library.is_remote_window(window) {
            catalog_sessions(core, window)
        } else {
            library.store(window).map(session_ids).unwrap_or_default()
        };
        candidates.extend(ids.into_iter().map(|id| (id, window)));
    }
    let ids: Vec<Uuid> = candidates.iter().map(|(id, _)| *id).collect();
    let resolution = resolve(target, &ids, None);
    let TargetResolution::Resolved(id) = resolution else {
        return Some(Route::Refused(resolution_error(Noun::Session, target, resolution)));
    };
    let window = candidates.iter().find(|(candidate, _)| *candidate == id)?.1;
    if !library.is_remote_window(window) {
        return None;
    }
    send_route(core, request, window)
}

/// Every session the catalog of remote window `window` lists, detached ones included.
fn catalog_sessions(core: &Core, window: Uuid) -> Vec<Uuid> {
    core.window_catalog(window)
        .map(|catalog| {
            catalog
                .workspaces
                .iter()
                .flat_map(|workspace| {
                    workspace
                        .sessions
                        .iter()
                        .map(crate::catalog::frames::CatalogSession::id)
                })
                .collect()
        })
        .unwrap_or_default()
}

/// `request` read as an operation for remote window `window`'s server. A command a page row cannot take is refused
/// here first: the row lists no pane, which the operation would read as an ended session.
fn send_route(core: &Core, request: &Request, window: Uuid) -> Option<Route> {
    if let Some(refusal) = super::companion_page::refusal(core, request) {
        return Some(Route::Refused(refusal));
    }
    let store = core.library().store(window)?;
    let sessions = catalog_sessions(core, window);
    let view = request::CatalogView {
        sessions: &sessions,
        catalog: core.window_catalog(window),
        not_connected: core.not_connected_refusal(window),
    };
    Some(match request::parse(request, store, &view) {
        Ok((operation, select)) => Route::Send {
            window,
            operation,
            select,
        },
        Err(error) => Route::Refused(ControlError::rejected(error)),
    })
}

/// A control request's route: the server's reply once it comes, or the refusal.
pub(crate) fn begin(core: &mut Core, request: &Request) -> Option<Dispatched> {
    Some(match route(core, request)? {
        Route::Send {
            window,
            operation,
            select,
        } => core.begin_remote_operation(window, operation, select),
        Route::Recent { window, clear } => core.begin_server_recent(window, clear),
        Route::PageResult { host, page } => core.begin_server_page_result(&host, page),
        Route::Refused(error) => Dispatched::done(Err(error)),
    })
}

/// The window the local dispatch would act on (upstream's `routedStore`): the placement window for a command that
/// makes a row or clears every flag, else the target's owner.
fn routed_window(core: &Core, request: &Request) -> Option<Uuid> {
    let resolver = Resolver::new(core.library());
    let args = request.args.as_ref();
    let window = args.and_then(|args| args.window.as_deref());
    let clears_flags = request.cmd == Command::Session(SessionCmd::Flag)
        && args.and_then(|args| args.mode.as_deref()) == Some("clear");
    match request.cmd {
        Command::Session(SessionCmd::New | SessionCmd::RemoteNew)
        | Command::Workspace(WorkspaceCmd::New)
        | Command::Live(_)
        | Command::Recent(_) => resolver.placement_window(window).ok().flatten(),
        _ if clears_flags => resolver.placement_window(window).ok().flatten(),
        Command::Workspace(_) => resolver
            .workspace(request.target.as_deref(), window)
            .ok()
            .map(|target| target.window),
        _ => {
            let first = args
                .and_then(|args| args.targets.as_ref())
                .and_then(|targets| targets.first());
            let target = first.map(String::as_str).or(request.target.as_deref());
            resolver.session(target, window).ok().map(|target| target.window)
        }
    }
}
