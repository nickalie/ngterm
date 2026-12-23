//! `session.remote.new` and File ▸ New Remote Session… (upstream's `ControlServer+RemoteSessionNew.swift` and
//! `AppActions+RemoteAttach.swift` `newRemoteSession`): the host is asked what it is, a desktop origin's window is
//! chosen, the origin's `ngtermctl session new` runs once over ssh (never retried, never done here; a far CLI too old
//! for a command's `--attach-pending` gets the line once more without it, [`super::origin_line`]), the origin is
//! listed until the session is attachable, and it attaches, selected unless `--no-select` asks otherwise, into the
//! workspace that was current when the request or the action started, never retargeted. A created session that cannot be attached is named with its
//! `live attach` recovery.
//!
//! Each run is a [`NewRemoteRun`] stepped on the main loop: a control request waits on it ([`begin`]), the GUI's runs
//! from the remote tick as a step of the Attach Remote flow ([`super::attach`]), whose pickers and panels it shows.

use std::time::Duration;

use ngterm_proto::{ControlResult, ControlWindowNode, PickItem, Request};
use uuid::Uuid;

use super::attach::{AttachFlow, HostMenu, Step as AttachStep};
use super::companions::{Answered, Step};
use super::connect_timeout::after_connect;
use super::origin_line::OriginLine;
use super::origin_replies::{COMPANION_DEADLINE, ListingWait, SESSION_NOUN, origin_created, reply_of};
use super::origin_sessions::Waiting;
use super::peer::{self, RemotePeer};
use super::session_new::{self, Origin, OriginKind, RemoteSessionCreate};
use super::ssh::control_command;
use super::tree::RemoteCommandResult;
use super::viewer::{Answer, run_off_thread, take_answer};
use crate::Core;
use crate::dispatch::Dispatched;
use crate::error::ControlError;
use crate::model::AppStore;
use crate::resolve::Resolver;

/// What the panels of the GUI's run are headed by.
pub(crate) const NEW_REMOTE_SESSION: &str = "New Remote Session";
/// How often a running ssh call is checked for its answer.
const POLL: Duration = Duration::from_millis(50);
/// How long the host may take to say what it is, as upstream's probe.
const PROBE_DEADLINE: Duration = Duration::from_secs(15);
const NO_WORKSPACE: &str = "no workspace to attach into";
const DESTINATION_CLOSED: &str = "the window or workspace to attach into was closed";

/// Where the new row goes here, taken before any picker or ssh wait so a selection that changes meanwhile cannot move
/// it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Destination {
    pub(crate) window: Uuid,
    pub(crate) workspace: Uuid,
    /// The workspace the origin creates in by default; `None` for the top-level sessions.
    pub(crate) name: Option<String>,
}

/// One session being created on another host and attached here.
#[derive(Debug)]
pub(crate) struct NewRemoteRun {
    request: RemoteSessionCreate,
    peer: RemotePeer,
    destination: Destination,
    /// The window whose picker asks which of a desktop origin's windows, for the GUI's run; a control request names
    /// one or is refused.
    picker: Option<Uuid>,
    stage: Stage,
    /// A progress line not shown yet.
    pub(crate) progress: Option<String>,
    /// The progress panel is to close, as a picker opens.
    pub(crate) close_panel: bool,
}

#[derive(Debug)]
enum Stage {
    /// The host's `version`.
    Probing(Answer),
    ListingWindows(Answer),
    ChoosingWindow {
        pick: String,
        /// The window whose picker asks.
        window: Uuid,
    },
    Creating(Answer),
    Waiting(Waiting),
}

/// A control request waiting on `run`.
fn drive(run: NewRemoteRun, after: Duration) -> Dispatched {
    Dispatched::Pending {
        after,
        resume: Box::new(move |core: &mut Core| match core.step_new_remote(run) {
            Step::Pending(run, after) => drive(run, after),
            Step::Done(outcome) => Dispatched::done((*outcome).map_err(ControlError::rejected)),
        }),
    }
}

/// `session.remote.new` (upstream's `newRemoteSession(_:)`).
pub(crate) fn begin(core: &mut Core, request: &Request) -> Dispatched {
    let create = match RemoteSessionCreate::parse(request) {
        Ok(create) => create,
        Err(error) => return Dispatched::done(Err(error)),
    };
    // a headless host has no window of its own to attach into
    if core.presenter_only() {
        return Dispatched::done(Err(ControlError::rejected(
            "session.remote.new is not supported on this platform",
        )));
    }
    let destination = match core.remote_session_destination(create.window.as_deref()) {
        Ok(destination) => destination,
        Err(error) => return Dispatched::done(Err(error)),
    };
    match core.start_new_remote(create, destination, None) {
        Ok(run) => drive(run, POLL),
        Err(reason) => Dispatched::done(Err(ControlError::rejected(reason))),
    }
}

impl Core {
    /// The current workspace of window `window`, the frontmost one when `None`.
    ///
    /// # Errors
    ///
    /// The window does not resolve, or it has no workspace.
    pub(crate) fn remote_session_destination(&self, window: Option<&str>) -> Result<Destination, ControlError> {
        let window = Resolver::new(self.library()).open_placement_window(window)?;
        self.workspace_destination(window)
            .ok_or_else(|| ControlError::rejected(NO_WORKSPACE))
    }

    /// The current workspace of open window `window`.
    pub(crate) fn workspace_destination(&self, window: Uuid) -> Option<Destination> {
        let store = self.library().store(window)?;
        let workspace = store.workspace(store.current_workspace_id()?)?;
        Some(Destination {
            window,
            workspace: workspace.id(),
            name: (!workspace.is_root()).then(|| workspace.name.clone()),
        })
    }

    /// Asks `create`'s host what it is, the run's first step; `picker` is the window that asks which origin window
    /// when there are several.
    ///
    /// # Errors
    ///
    /// The host cannot be handed to ssh, or no thread could run the call.
    pub(crate) fn start_new_remote(
        &mut self,
        request: RemoteSessionCreate,
        destination: Destination,
        picker: Option<Uuid>,
    ) -> Result<NewRemoteRun, String> {
        let host = request.host.clone();
        let peer = peer::peer_of(&host);
        let answer = self
            .ask_host(&host, peer, &["version"], PROBE_DEADLINE)
            .ok_or_else(|| "invalid host".to_owned())?;
        Ok(NewRemoteRun {
            request,
            peer,
            destination,
            picker,
            stage: Stage::Probing(answer),
            progress: Some(format!("asking {host} what it runs…")),
            close_panel: false,
        })
    }

    fn ask_host<S: AsRef<str>>(
        &self,
        host: &str,
        peer: RemotePeer,
        arguments: &[S],
        deadline: Duration,
    ) -> Option<Answer> {
        let argv = control_command(host, peer, arguments).ok()?;
        run_off_thread(&self.remote.runner, argv, after_connect(host, deadline))
    }

    /// Moves `run` on by what has arrived.
    pub(crate) fn step_new_remote(&mut self, mut run: NewRemoteRun) -> Step<NewRemoteRun> {
        let arrived = match &run.stage {
            Stage::Probing(answer) | Stage::ListingWindows(answer) | Stage::Creating(answer) => take_answer(answer),
            Stage::ChoosingWindow { .. } | Stage::Waiting(_) => None,
        };
        let stage = std::mem::replace(&mut run.stage, Stage::Creating(Answer::default()));
        match (stage, arrived) {
            (Stage::ChoosingWindow { pick, window }, _) => self.new_remote_choosing_window(run, pick, window),
            (Stage::Waiting(waiting), _) => self.new_remote_waiting(run, waiting),
            (Stage::Probing(_), Some(result)) => self.new_remote_probed(run, &result),
            (Stage::ListingWindows(_), Some(result)) => self.new_remote_listed_windows(run, &result),
            (Stage::Creating(_), Some(result)) => self.new_remote_created(run, &result),
            (stage, None) => {
                run.stage = stage;
                Step::Pending(run, POLL)
            }
        }
    }

    fn new_remote_probed(&mut self, run: NewRemoteRun, result: &RemoteCommandResult) -> Step<NewRemoteRun> {
        let host = run.request.host.clone();
        let kind = if result.status == 0 {
            session_new::origin_kind(&result.stdout, &host)
        } else {
            Err(None)
        };
        let kind = match kind {
            Ok(kind) => kind,
            Err(reason) => {
                return done(Err(
                    reason.unwrap_or_else(|| format!("{host} did not answer; nothing was created"))
                ));
            }
        };
        match kind {
            OriginKind::Server if run.request.origin_window.is_some() => {
                done(Err(session_new::server_has_no_windows(&host)))
            }
            OriginKind::Server => self.new_remote_create(run, &Origin::Server),
            OriginKind::Desktop => self.new_remote_list_windows(run),
        }
    }

    fn new_remote_list_windows(&mut self, mut run: NewRemoteRun) -> Step<NewRemoteRun> {
        let Some(answer) = self.ask_host(&run.request.host, run.peer, &["window", "list"], PROBE_DEADLINE) else {
            return done(Err("invalid host".to_owned()));
        };
        run.stage = Stage::ListingWindows(answer);
        Step::Pending(run, POLL)
    }

    fn new_remote_listed_windows(&mut self, mut run: NewRemoteRun, result: &RemoteCommandResult) -> Step<NewRemoteRun> {
        let host = run.request.host.clone();
        let windows = (result.status == 0)
            .then(|| reply_of(result))
            .flatten()
            .and_then(|reply| reply.result)
            .and_then(|result| result.windows);
        let Some(windows) = windows else {
            return done(Err(format!("{host} did not list its windows")));
        };
        let offered: Vec<&ControlWindowNode> = session_new::offered(&windows);
        if let Some(picker) = run.picker
            && run.request.origin_window.is_none()
            && offered.len() > 1
        {
            let items = offered
                .iter()
                .map(|window| PickItem {
                    id: window.id.clone(),
                    label: window.name.clone(),
                    ..PickItem::default()
                })
                .collect();
            run.close_panel = true;
            let prompt = format!("New session in which window of {host}?");
            let Some(pick) = self.open_internal_pick(picker, items, &prompt) else {
                self.action_failed(NEW_REMOTE_SESSION, picker, None, super::attach::PICKER_BUSY);
                return done(Ok(ControlResult::default()));
            };
            run.stage = Stage::ChoosingWindow { pick, window: picker };
            return Step::Pending(run, POLL);
        }
        match session_new::choose_window(&host, &windows, run.request.origin_window.as_deref()) {
            Ok(window) => {
                let origin = Origin::Desktop {
                    window: window.id.clone(),
                };
                self.new_remote_create(run, &origin)
            }
            Err(reason) => done(Err(reason)),
        }
    }

    fn new_remote_choosing_window(&mut self, mut run: NewRemoteRun, pick: String, window: Uuid) -> Step<NewRemoteRun> {
        match self.picked(window, &pick) {
            super::attach::Picked::Waiting => {
                run.stage = Stage::ChoosingWindow { pick, window };
                Step::Pending(run, POLL)
            }
            super::attach::Picked::Chosen(id, _) => self.new_remote_create(run, &Origin::Desktop { window: id }),
            // a dismissed picker creates nothing and has nothing to say
            super::attach::Picked::Ended => done(Ok(ControlResult::default())),
        }
    }

    /// Runs the origin's `session new` once.
    fn new_remote_create(&mut self, mut run: NewRemoteRun, origin: &Origin) -> Step<NewRemoteRun> {
        let host = run.request.host.clone();
        let name = run
            .request
            .workspace_name
            .clone()
            .or_else(|| run.destination.name.clone());
        let arguments = run.request.arguments(origin, name.as_deref());
        let attaching = run.request.command.is_some();
        let answer = OriginLine::new(&host, run.peer, &arguments, &[] as &[&str], attaching)
            .ok()
            .and_then(|line| run_off_thread(&self.remote.runner, line, after_connect(&host, COMPANION_DEADLINE)));
        let Some(answer) = answer else {
            return done(Err("invalid host".to_owned()));
        };
        run.progress = Some(format!("creating a session on {host}…"));
        run.stage = Stage::Creating(answer);
        Step::Pending(run, POLL)
    }

    /// A creation whose outcome is unknown is reported, never resent.
    fn new_remote_created(&mut self, mut run: NewRemoteRun, result: &RemoteCommandResult) -> Step<NewRemoteRun> {
        let host = run.request.host.clone();
        if result.refused_arguments() {
            return done(Err(session_new::too_old(&host)));
        }
        let created = match origin_created(result, &host, SESSION_NOUN) {
            Ok(created) => created,
            Err(reason) => return done(Err(reason)),
        };
        run.progress = Some("attaching the session…".to_owned());
        run.stage = Stage::Waiting(Waiting {
            wait: ListingWait::for_host(created, self.remote_now(), &host),
            read: None,
        });
        Step::Pending(run, Duration::ZERO)
    }

    /// Lists the origin until the created session is attachable, then attaches it at the destination, which is read
    /// again after every wait and never retargeted.
    fn new_remote_waiting(&mut self, mut run: NewRemoteRun, mut waiting: Waiting) -> Step<NewRemoteRun> {
        let host = run.request.host.clone();
        let (remote, tree) = match self.next_listing(&host, run.peer, &mut waiting) {
            Ok(Some(listed)) => listed,
            Ok(None) => {
                run.stage = Stage::Waiting(waiting);
                return Step::Pending(run, POLL);
            }
            Err(reason) => return done(Err(waiting.wait.unattached(&host, &reason))),
        };
        let Destination { window, workspace, .. } = run.destination;
        let present = self
            .library()
            .store(window)
            .filter(|_| self.library().is_open(window))
            .is_some_and(|store| store.workspace(workspace).is_some());
        if !present {
            return done(Err(waiting.wait.unattached(&host, DESTINATION_CLOSED)));
        }
        let placement = super::attach::Placement {
            window,
            workspace,
            at: None,
            parent: None,
            select: !run.request.no_select,
        };
        done(
            self.attach_remote_session(&remote, &tree, &host, placement)
                .map_err(|error| waiting.wait.unattached(&host, &error.to_string())),
        )
    }
}

// MARK: - File ▸ New Remote Session…

impl Core {
    /// File ▸ New Remote Session… in window `window` (upstream's `newRemoteSession()`): with one configured machine it
    /// asks that one at once, with several the window's picker asks which first; the row lands in the workspace that
    /// was current now, whatever is selected by the time the picks and ssh waits end. Commit afterwards.
    pub fn new_remote_session_action(&mut self, window: Uuid) {
        if !self.library().is_open(window) || self.modal_pending(window) || self.library().is_remote_window(window) {
            return;
        }
        let Some(destination) = self.workspace_destination(window) else {
            return;
        };
        self.new_remote_session_at(window, destination);
    }

    /// File ▸ New Remote Session… for a row at `destination`.
    pub(super) fn new_remote_session_at(&mut self, window: Uuid, destination: Destination) {
        if !self.library().is_open(window) || self.modal_pending(window) {
            return;
        }
        let menu = HostMenu::NewSession {
            window,
            destination: destination.clone(),
        };
        if self.host_menu_waits(menu) {
            return;
        }
        let remotes = self.configured_remotes().to_vec();
        let Some(first) = remotes.first() else {
            return;
        };
        let hud_session = self.library().store(window).and_then(AppStore::selected_session_id);
        let mut flow = AttachFlow::new(window, hud_session);
        flow.action = NEW_REMOTE_SESSION;
        if remotes.len() == 1 {
            let host = first.destination.clone();
            if let Some(flow) = self.start_gui_new_remote(flow, host, destination) {
                self.remote.viewer.attach_flows.push(flow);
            }
            return;
        }
        let items = self.remote_host_items();
        let Some(pick) = self.open_internal_pick(window, items, "New session on which host?") else {
            return;
        };
        flow.step = AttachStep::ChoosingNewSessionHost { pick, destination };
        self.remote.viewer.attach_flows.push(flow);
    }

    /// Starts the run on `host` as `flow`'s next step; `None` once the flow ended.
    pub(super) fn start_gui_new_remote(
        &mut self,
        mut flow: AttachFlow,
        host: String,
        destination: Destination,
    ) -> Option<AttachFlow> {
        let request = RemoteSessionCreate {
            host,
            ..RemoteSessionCreate::default()
        };
        let window = flow.window;
        match self.start_new_remote(request, destination, Some(window)) {
            Ok(run) => self.advance_gui_new_remote_with(flow, Step::Pending(run, POLL)),
            Err(reason) => {
                self.attach_failed(&mut flow, &reason);
                None
            }
        }
    }

    /// Moves the GUI's run on, showing its progress and its failure in the flow's panels; `None` once it ended.
    pub(super) fn advance_gui_new_remote(&mut self, flow: AttachFlow, run: NewRemoteRun) -> Option<AttachFlow> {
        let step = self.step_new_remote(run);
        self.advance_gui_new_remote_with(flow, step)
    }

    fn advance_gui_new_remote_with(&mut self, mut flow: AttachFlow, step: Step<NewRemoteRun>) -> Option<AttachFlow> {
        match step {
            Step::Pending(mut run, _) => {
                if std::mem::take(&mut run.close_panel) {
                    self.attach_close_hud(&mut flow);
                }
                if let Some(progress) = run.progress.take() {
                    self.attach_progress(&mut flow, &progress);
                }
                flow.step = AttachStep::NewRemoteSession(Box::new(run));
                Some(flow)
            }
            Step::Done(outcome) => {
                match *outcome {
                    Ok(_) => self.attach_close_hud(&mut flow),
                    Err(reason) => self.attach_failed(&mut flow, &reason),
                }
                None
            }
        }
    }
}

fn done(answered: Answered) -> Step<NewRemoteRun> {
    Step::Done(Box::new(answered))
}
