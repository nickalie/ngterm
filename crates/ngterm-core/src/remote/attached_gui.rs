//! A GUI action on a row attached from another machine that runs on its origin (upstream's
//! `AppActions.forwardAttached`): the request goes through [`super::attached_route`], a panel over the row says the
//! origin is being asked, and a refusal or failure replaces it. The remote tick moves the run on, so the main loop
//! never waits on ssh.

use std::time::Instant;

use ngterm_proto::command::SessionCmd;
use ngterm_proto::{Command, Request, Response};
use uuid::Uuid;

use super::attach::{ActionPanel, PROGRESS_SECONDS};
use super::attached::AttachedOrigin;
use crate::Core;
use crate::commands::args_of;
use crate::dispatch::{Dispatched, Resume};
use crate::resolve::Resolver;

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
    /// The slot generation of the panel this run opened.
    owned_hud: Option<u64>,
    /// When the run is moved on next.
    due: Instant,
    resume: Option<Resume>,
}

impl Core {
    /// [`Core::forward_attached_gui`] for a request the GUI makes on its target row, named by the command.
    pub(crate) fn forward_attached_request(&mut self, request: &Request) -> bool {
        let args = args_of(request);
        let Ok(resolved) = Resolver::new(self.library()).session(request.target.as_deref(), args.window.as_deref())
        else {
            return false;
        };
        self.forward_attached_gui(resolved.window, resolved.session, request, action_name(request.cmd))
    }

    /// Sends `request`, the GUI's `action` on row `session` of window `window`, to the row's origin when the row is
    /// attached from another machine. Whether it went there; false runs the action here.
    pub(crate) fn forward_attached_gui(
        &mut self,
        window: Uuid,
        session: Uuid,
        request: &Request,
        action: &'static str,
    ) -> bool {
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
            owned_hud: None,
            due: Instant::now(),
            resume: None,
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
                run.owned_hud = self.open_action_hud(&panel, &text, PROGRESS_SECONDS, true);
                run.due = Instant::now() + after;
                run.resume = Some(resume);
                self.remote.viewer.attached_forwards.push(run);
            }
        }
        true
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
            .and_then(|store| store.session(run.session))
            .map(crate::model::Session::id);
        self.action_failed(run.action, run.window, session, &reason);
    }
}
