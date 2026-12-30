//! A command that waits for a listing acts on what it named when it came. The selection, the panes of a session and the
//! frontmost window can change in the wait, so `active`, a role and a prefix become ids before it.

use ngterm_proto::command::{AgentCmd, AskCmd, SessionCmd, SurfaceCmd};
use ngterm_proto::{Command, Request};

use crate::Core;
use crate::commands::{agent, args_of, messages, parse_surface_pane, surface_target};
use crate::model::{OverlayPane, PaneAddress, Session, StatusPane};
use crate::pane_env::uuid_string;
use crate::resolve::{Resolver, SessionTarget};

/// `request` with ids for the window, the workspace, the sessions and the panes it names; as it is when it names none, or
/// nothing that resolves.
pub(crate) fn pinned(core: &Core, request: &Request) -> Request {
    match request.cmd {
        Command::Session(SessionCmd::Type | SessionCmd::Text | SessionCmd::Progress)
        | Command::Agent(AgentCmd::Get)
        | Command::Ask(AskCmd::Agent) => pinned_pane(core, request),
        Command::Surface(SurfaceCmd::Cursor) => surface_target::pinned_cursor(core, request),
        Command::Msg(_) => Some(messages::pinned(core, request)),
        Command::Tree => pinned_window(core, request),
        _ => None,
    }
    .unwrap_or_else(|| request.clone())
}

fn pinned_window(core: &Core, request: &Request) -> Option<Request> {
    let window = Resolver::new(core.library())
        .placement_window(args_of(request).window.as_deref())
        .ok()??;
    let mut pinned = request.clone();
    pinned.args.get_or_insert_default().window = Some(uuid_string(window));
    Some(pinned)
}

fn pinned_pane(core: &Core, request: &Request) -> Option<Request> {
    let window = args_of(request).window.as_deref();
    let target = Resolver::new(core.library())
        .session(request.target.as_deref(), window)
        .ok()?;
    let session = core.library().store(target.window)?.session(target.session)?;
    let pane_id = match request.cmd {
        Command::Agent(_) => agent::named_pane(core, request).map(uuid_string),
        _ => named_role(request, session).and_then(|pane| session.pane_id_of(pane)),
    };
    Some(with_ids(request, target, pane_id))
}

/// `request` at the session `target`, and at the pane `pane_id` alone when there is one: a role beside it would take the
/// command to another pane when that one is gone.
pub(crate) fn with_ids(request: &Request, target: SessionTarget, pane_id: Option<String>) -> Request {
    let mut pinned = request.clone();
    pinned.target = Some(uuid_string(target.session));
    let args = pinned.args.get_or_insert_default();
    args.window = Some(uuid_string(target.window));
    if pane_id.is_some() {
        (args.pane, args.pane_id) = (None, pane_id);
    }
    pinned
}

/// The pane of `session` that `request` names, or the one its command takes by default.
fn named_role(request: &Request, session: &Session) -> Option<StatusPane> {
    let args = args_of(request);
    let asks = request.cmd == Command::Ask(AskCmd::Agent);
    let raw = args.pane.as_deref();
    // refused by the command itself, which an id in its place would hide
    if asks && raw.is_some_and(|raw| OverlayPane::from_control_name(raw).is_none()) {
        return None;
    }
    match session.pane_address(args.pane_id.as_deref(), parse_surface_pane(raw).ok()?) {
        PaneAddress::Pane(Some(pane)) => Some(pane),
        PaneAddress::Pane(None) if asks => None,
        PaneAddress::Pane(None) if request.cmd == Command::Session(SessionCmd::Text) => Some(session.on_screen_pane()),
        PaneAddress::Pane(None) => Some(StatusPane::Left),
        PaneAddress::UnknownToken(_) => None,
    }
}
