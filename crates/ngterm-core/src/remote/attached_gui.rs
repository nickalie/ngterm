//! A GUI action on a row attached from another machine that runs on its origin (upstream's
//! `AppActions.forwardAttached`): the request goes through [`super::attached_route`], a panel over the row says the
//! origin is being asked, and a refusal or failure replaces it. The remote tick moves the run on, so the main loop
//! never waits on ssh.

use std::time::Instant;

use ngterm_proto::command::SessionCmd;
use ngterm_proto::{Args, Command, Request, Response};
use uuid::Uuid;

use super::attach::{ActionPanel, PanelKind};
use super::attached::AttachedOrigin;
use crate::Core;
use crate::commands::args_of;
use crate::dispatch::{Dispatched, Resume};
use crate::pane_env::uuid_string;
use crate::resolve::Resolver;
use crate::sidebar_batch::SidebarBatch;

/// The name a failure panel gives the GUI's action, upstream's where it has one.
fn action_name(cmd: Command) -> &'static str {
    match cmd {
        Command::Session(SessionCmd::Split) => "Split",
        Command::Session(SessionCmd::SplitClose) => "Close Split",
        Command::Session(SessionCmd::CompanionConvert) => "Convert to Companion",
        Command::Session(SessionCmd::CompanionMove) => "Move Companion",
        Command::Session(SessionCmd::CompanionPromote) => "Make Top-Level Session",
        Command::Session(SessionCmd::Duplicate) => "Duplicate Session",
        Command::Session(SessionCmd::Scratch) => "Scratch",
        other => other.wire_name(),
    }
}

/// One GUI forward waiting for its origin, and the panel it opened.
pub(crate) struct GuiForward {
    action: &'static str,
    window: Uuid,
    session: Uuid,
    host: String,
    /// A failure shows over the row only while it is selected, else as a notification.
    only_selected: bool,
    /// The slot generation of the panel this run opened.
    owned_hud: Option<u64>,
    /// When the run is moved on next.
    due: Instant,
    resume: Option<Resume>,
    /// The steps of the drop this run belongs to that wait for its reply.
    rest: Option<SidebarBatch>,
}

impl Core {
    /// Sends `request`, a GUI action on its target row, to the row's origin when the row is attached from another
    /// machine. Whether it went there; false runs the action here.
    pub(crate) fn forward_attached_request(&mut self, request: &Request) -> bool {
        self.forward_attached_gui(request, &mut None)
    }

    /// [`Core::forward_attached_request`] for one step of a drop, whose `rest` runs once the origin did it.
    ///
    /// # Errors
    ///
    /// `rest` back when the step runs here.
    pub(crate) fn forward_attached_step(&mut self, request: &Request, rest: SidebarBatch) -> Result<(), SidebarBatch> {
        let mut rest = Some(rest);
        self.forward_attached_gui(request, &mut rest);
        rest.map_or(Ok(()), Err)
    }

    /// [`Core::forward_attached_request`], which takes `rest` along when the request goes to the origin.
    fn forward_attached_gui(&mut self, request: &Request, rest: &mut Option<SidebarBatch>) -> bool {
        let args = args_of(request);
        let Ok(resolved) = Resolver::new(self.library()).session(request.target.as_deref(), args.window.as_deref())
        else {
            return false;
        };
        let (window, session, action) = (resolved.window, resolved.session, action_name(request.cmd));
        let Some(host) = self
            .library()
            .store(window)
            .and_then(|store| store.session(session))
            .and_then(AttachedOrigin::of)
            .map(|origin| origin.host)
        else {
            return false;
        };
        let Some(dispatched) = super::attached_route::begin(self, request) else {
            return false;
        };
        let mut run = GuiForward {
            action,
            window,
            session,
            host,
            only_selected: false,
            owned_hud: None,
            due: Instant::now(),
            resume: None,
            rest: rest.take(),
        };
        match dispatched {
            Dispatched::Done(response) => self.finish_gui_forward(&mut run, &response),
            Dispatched::Pending { after, resume } => {
                let panel = ActionPanel {
                    action,
                    window,
                    session,
                };
                let text = format!("asking {}…", run.host);
                run.owned_hud = self.open_action_hud(&panel, &text, PanelKind::Progress, None);
                run.due = Instant::now() + after;
                run.resume = Some(resume);
                self.remote.viewer.attached_forwards.push(run);
            }
        }
        true
    }

    /// Renames attached row `session` of `window` through its origin (upstream's `AppActions.renameSession`): it waits
    /// with no panel, as the row keeps its name until the origin answers.
    pub(crate) fn rename_attached_from_gui(&mut self, window: Uuid, session: Uuid, name: String) {
        let request = Request {
            cmd: Command::Session(SessionCmd::Rename),
            target: Some(uuid_string(session)),
            args: Some(Args {
                name: Some(name),
                window: Some(uuid_string(window)),
                ..Args::default()
            }),
        };
        let Some(dispatched) = super::origin_rename::begin(self, &request) else {
            return;
        };
        let host = self
            .library()
            .held_session(session)
            .and_then(crate::model::Session::remote_host)
            .unwrap_or_default()
            .to_owned();
        let mut run = GuiForward {
            action: "Rename Session",
            window,
            session,
            host,
            only_selected: true,
            owned_hud: None,
            due: Instant::now(),
            resume: None,
            rest: None,
        };
        match dispatched {
            Dispatched::Done(response) => self.finish_gui_forward(&mut run, &response),
            Dispatched::Pending { after, resume } => {
                run.due += after;
                run.resume = Some(resume);
                self.remote.viewer.attached_forwards.push(run);
            }
        }
    }

    /// Moves every GUI forward on whose wait is over.
    pub(crate) fn advance_attached_forwards(&mut self, now: Instant) {
        for mut run in std::mem::take(&mut self.remote.viewer.attached_forwards) {
            if run.due > now {
                self.remote.viewer.attached_forwards.push(run);
                continue;
            }
            let Some(resume) = run.resume.take() else {
                continue;
            };
            match resume(self) {
                Dispatched::Done(response) => self.finish_gui_forward(&mut run, &response),
                Dispatched::Pending { after, resume } => {
                    run.due = now + after;
                    run.resume = Some(resume);
                    self.remote.viewer.attached_forwards.push(run);
                }
            }
        }
    }

    fn finish_gui_forward(&mut self, run: &mut GuiForward, response: &Response) {
        if let Some(owned) = run.owned_hud.take() {
            self.close_owned_hud(run.session, owned);
        }
        if response.ok {
            self.note_user_activity(run.session);
            if let Some(rest) = run.rest.take() {
                self.run_sidebar_batch(rest);
            }
            return;
        }
        let reason = response
            .error
            .clone()
            .unwrap_or_else(|| format!("{} did not reach {}", run.action, run.host));
        tracing::info!(
            action = run.action,
            reason,
            "an attached row's action did not run on its origin"
        );
        let session = self
            .library()
            .store(run.window)
            .filter(|store| !run.only_selected || store.selected_session_id() == Some(run.session))
            .and_then(|store| store.session(run.session))
            .map(crate::model::Session::id);
        self.action_failed(run.action, run.window, session, &reason);
    }
}
