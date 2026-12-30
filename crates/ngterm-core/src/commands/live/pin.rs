//! A command that waits for a listing acts on what it named when it came. The selection, the panes of a session and the
//! frontmost window can change in the wait, so `active`, a role and a prefix become ids before it. Here are the commands
//! that run again after the wait; `session.type`, `live.kill` and `msg.*` find their panes themselves.

use ngterm_proto::command::{SessionCmd, SurfaceCmd};
use ngterm_proto::{Command, Request};

use crate::Core;
use crate::commands::{args_of, parse_surface_pane, surface_target};
use crate::model::{PaneAddress, StatusPane};
use crate::pane_env::uuid_string;
use crate::resolve::{Resolver, SessionTarget};

/// `request` with ids for the window, the session and the pane it names; as it is when it names none. Its run got as far
/// as the listing, so what it names resolves.
pub(super) fn pinned(core: &Core, request: &Request) -> Request {
    let mut pinned = request.clone();
    let args = pinned.args.get_or_insert_default();
    if request.cmd == Command::Tree {
        let window = Resolver::new(core.library()).placement_window(args.window.as_deref());
        args.window = window.ok().flatten().map(uuid_string).or(args.window.take());
    } else if let Some((target, pane)) = named_pane(core, request) {
        args.window = Some(uuid_string(target.window));
        // a role beside the id would take the command to another pane when that one is gone
        (args.pane, args.pane_id) = (None, Some(pane));
        pinned.target = Some(uuid_string(target.session));
    }
    pinned
}

/// The session and the pane id that `request` names, or those its command takes by default.
fn named_pane(core: &Core, request: &Request) -> Option<(SessionTarget, String)> {
    let args = args_of(request);
    let (target, role) = if request.cmd == Command::Surface(SurfaceCmd::Cursor) {
        let (target, pane) = surface_target::cursor_pane(core, request)?;
        (target, Some(pane))
    } else {
        let resolver = Resolver::new(core.library());
        let target = resolver.session(request.target.as_deref(), args.window.as_deref());
        (target.ok()?, parse_surface_pane(args.pane.as_deref()).ok()?)
    };
    let session = core.library().store(target.window)?.session(target.session)?;
    let pane_id = args.pane_id.as_deref();
    let pane = match session.pane_address(pane_id, role) {
        PaneAddress::Pane(Some(pane)) => pane,
        PaneAddress::Pane(None) if request.cmd == Command::Session(SessionCmd::Text) => session.on_screen_pane(),
        PaneAddress::Pane(None) => StatusPane::Left,
        PaneAddress::UnknownToken(_) => return None,
    };
    // `agent.get` takes a right pane with no split for the main pane
    let pane = session
        .pane_id_of(pane)
        .or_else(|| session.pane_id_of(StatusPane::Left));
    Some((target, pane?))
}
