//! A command that waits for a listing acts on what it named when it came. The selection, the panes of a session and the
//! frontmost window can change in the wait, so `active`, a role and a prefix become ids before it. Here are the commands
//! that run again after the wait; `session.type`, `live.kill` and `msg.*` find their panes themselves.

use ngterm_proto::command::{AgentCmd, SessionCmd, SurfaceCmd};
use ngterm_proto::{Command, Request};

use crate::Core;
use crate::commands::{agent, args_of, parse_surface_pane, progress, surface_target};
use crate::model::{PaneAddress, StatusPane};
use crate::pane_env::uuid_string;
use crate::resolve::{Resolver, SessionTarget};

/// `request` with ids for the window, the session and the pane it names; as it is when it names none.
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

/// The session and the pane id that `request` names, or those its command takes by default, by the rule of that command.
fn named_pane(core: &Core, request: &Request) -> Option<(SessionTarget, String)> {
    let session_of = |target: SessionTarget| core.library().store(target.window)?.session(target.session);
    let (target, pane) = match request.cmd {
        Command::Agent(AgentCmd::Get) => return agent::named_pane(core, request),
        Command::Surface(SurfaceCmd::Cursor) => surface_target::cursor_pane(core, request)?,
        Command::Session(SessionCmd::Progress) => progress::named_pane(core, request)?,
        _ => {
            let args = args_of(request);
            let resolver = Resolver::new(core.library());
            let target = resolver
                .session(request.target.as_deref(), args.window.as_deref())
                .ok()?;
            let session = session_of(target)?;
            let role = parse_surface_pane(args.pane.as_deref()).ok()?;
            let pane = match session.pane_address(args.pane_id.as_deref(), role) {
                PaneAddress::Pane(Some(pane)) => pane,
                PaneAddress::Pane(None) if request.cmd == Command::Session(SessionCmd::Text) => {
                    session.on_screen_pane()
                }
                PaneAddress::Pane(None) => StatusPane::Left,
                PaneAddress::UnknownToken(_) => return None,
            };
            (target, pane)
        }
    };
    Some((target, session_of(target)?.pane_id_of(pane)?))
}
