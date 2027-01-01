//! Companions of a remote row (upstream's `ControlServer+RemoteCompanions.swift` and the remote half of
//! `AppActions+Companions.swift`): New Companion, Duplicate as Companion and a page companion on a row attached from
//! another machine are that machine's to create. Its `ngtermctl` is run once over ssh ([`super::origin_line`], never
//! retried, never done here; a far CLI too old for `--attach-pending` gets the line once more without it), the origin
//! is polled until the new session is attachable, and it is attached here under the row's group. A companion created
//! there but not attached here is named with the line that attaches it.
//!
//! A page companion stays the other machine's: the row here shows one attachment of it (`session.companion.page.attach`
//! there), over its own page channel, and closes when the page ends there, its outcome copied in first. `live attach`
//! of a page companion attaches it under the one row here showing its parent; of a top-level page session, as a
//! top-level row of the destination workspace (the window's current one by default), which takes the origin's later
//! companions under it.
//!
//! Each run is a [`CompanionFlow`] stepped on the main loop: a control request waits on it ([`drive`]), the GUI's runs
//! from the remote tick with a progress and a failure HUD over the row ([`Core::begin_gui_remote_companion`]). Closing
//! a remote companion here only detaches it, as closing any remote row does.
//!
//! A headless origin shows no page itself, so it hands each page companion created under a presented row to this
//! machine (`companion.page`, this build's addition), which attaches it as `live attach` would
//! ([`Core::attach_handed_companion`]). One shown here already, by this machine's own create too, is never shown twice
//! by these two; `live attach` of a page shown here still shows it again, as upstream's does. A row that a relaunch
//! restored and that still waits for its page shows nothing yet, so any of these attaches fills that row.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use ngterm_proto::command::SessionCmd;
use ngterm_proto::{Command, ControlRemoteSession, ControlRemoteTree, ControlResult};
use uuid::Uuid;

use super::attach::{ActionPanel, AttachRequest, PanelKind, Placement};
use super::attach_workspace::Destination;
use super::connect_timeout::after_connect;
use super::frames::{self, PresentationCompanion, PresentationPage};
use super::origin_line::{ACCEPT_FILES, MARKDOWN_COMPANION, OriginLine};
use super::origin_replies::{
    COMPANION_DEADLINE, NOT_ATTACHABLE, PAUSE, READY_BUDGET, option_argument, origin_created, read_peer_tree, reply_of,
    unattached,
};
use super::peer::{self, RemotePeer};
use super::replica_page;
use super::ssh::{control_command, page_serve_command};
use super::tree::{RemoteCommandResult, tree_deadline};
use super::viewer::{Answer, run_off_thread, take_answer};
use crate::Core;
use crate::dispatch::Dispatched;
use crate::error::ControlError;
use crate::html::{HtmlPageFlags, HtmlSource};
use crate::model::{
    CompanionOptions, RemoteBinding, RemoteOrigin, ReplicaPageRefusal, ReplicaPageRoot, ReplicaPageSeed,
    SessionContent, SidebarTint,
};
use crate::pane_env::uuid_string;
use crate::resolve::Resolver;

/// What a created companion is called in the messages about it.
const COMPANION_NOUN: &str = "companion";
/// What an origin too old for companions lacks.
const FOR_COMPANIONS: &str = "for companions";
/// How often a running ssh call is checked for its answer.
const POLL: Duration = Duration::from_millis(50);
const NOT_ATTACHED: &str = "the remote session is not attached";
const INVALID_HOST: &str = "invalid host";
const PARENT_CLOSED: &str = "its parent row here was closed";
/// Upstream's refusal of a top-level page whose destination closed during the handover.
const DESTINATION_CLOSED: &str = "the window or workspace to attach into was closed";

/// Upstream's refusal of a restored page whose row closed during the handover.
const ROW_CLOSED: &str = "the row here was closed";

/// A page companion the origin is asked to open: the page `session.companion.page` validated.
#[derive(Debug, Clone)]
pub(crate) struct RemotePage {
    pub(crate) source: HtmlSource,
    pub(crate) flags: HtmlPageFlags,
    pub(crate) background_color: Option<String>,
}

/// A companion the origin of a remote row is asked to create under its own session (upstream's
/// `RemoteCompanionRequest`).
#[derive(Debug, Clone)]
pub(crate) enum RemoteCompanionRequest {
    Terminal(CompanionOptions),
    Duplicate,
    Page(RemotePage),
}

impl RemoteCompanionRequest {
    fn tint(&self) -> Option<SidebarTint> {
        match self {
            Self::Terminal(options) => options.tint,
            Self::Duplicate | Self::Page(_) => None,
        }
    }

    /// Whether the companion can start a program in a pane this machine attaches: a duplicate replays the parent's
    /// programs, a terminal only one with a command, and a page has no pane.
    fn attaches_pane(&self) -> bool {
        match self {
            Self::Terminal(options) => options.command.is_some(),
            Self::Duplicate => true,
            Self::Page(_) => false,
        }
    }

    fn command(&self) -> Command {
        Command::Session(match self {
            Self::Terminal(_) => SessionCmd::CompanionNew,
            Self::Duplicate => SessionCmd::CompanionDuplicate,
            Self::Page(_) => SessionCmd::CompanionPage,
        })
    }

    /// Why an origin whose CLI refused the command line made nothing (upstream's `tooOld(on:)`).
    fn refused_by_old_cli(&self, host: &str, peer: RemotePeer) -> String {
        match self {
            Self::Page(page) if page.flags.accept_files => peer::too_old(peer, host, &format!("for {ACCEPT_FILES}")),
            Self::Page(page) if matches!(page.source, HtmlSource::Markdown { .. }) => {
                peer::too_old(peer, host, &format!("for {MARKDOWN_COMPANION}"))
            }
            _ => peer::too_old(peer, host, FOR_COMPANIONS),
        }
    }

    /// The origin's command line: the origin keeps its own selection, as the companion is wanted here, not there.
    fn arguments(&self, origin: &str) -> Vec<String> {
        let words = |list: &[&str]| list.iter().map(|word| (*word).to_owned()).collect::<Vec<String>>();
        match self {
            Self::Duplicate => words(&["session", "duplicate", "--companion", "--target", origin, "--no-select"]),
            Self::Terminal(options) => {
                let mut arguments = words(&["session", "new", "--parent", origin, "--no-select"]);
                arguments.extend(option_argument("--cwd", options.cwd.as_deref()));
                arguments.extend(option_argument("--command", options.command.as_deref()));
                if options.wait {
                    arguments.push("--wait".to_owned());
                }
                arguments.extend(option_argument("--name", options.name.as_deref()));
                arguments
            }
            Self::Page(page) => page_arguments(page, origin),
        }
    }
}

/// Why a created companion is not attached here.
enum NotAttached {
    /// A row outside the parent's group already shows it.
    ShownOutsideGroup,
    Failed(String),
}

/// The failure of a companion `created` on `host` but not attached here; a row outside the group that shows it gets no
/// `live attach` hint, as that attach answers with the same row.
fn created_not_attached(created: &str, host: &str, reason: NotAttached) -> String {
    match reason {
        NotAttached::ShownOutsideGroup => {
            format!("created {COMPANION_NOUN} {created} on {host}; a row outside this group already shows it")
        }
        NotAttached::Failed(reason) => unattached(COMPANION_NOUN, created, host, &reason),
    }
}

/// A page companion's line: a file path is the origin's own, as the page is that machine's and is served from there.
fn page_arguments(page: &RemotePage, origin: &str) -> Vec<String> {
    let mut arguments: Vec<String> = ["session", "overlay", "open", "--companion", "--target", origin]
        .map(str::to_owned)
        .to_vec();
    match &page.source {
        HtmlSource::File { path, grant_root } => {
            arguments.extend(["--html".to_owned(), path.clone()]);
            if let Some(root) = grant_root {
                arguments.extend(["--cwd".to_owned(), root.clone()]);
            }
        }
        HtmlSource::Url(url) => arguments.extend(["--url".to_owned(), url.as_str().to_owned()]),
        HtmlSource::Markdown { path } => arguments.extend(["--markdown".to_owned(), path.clone()]),
        HtmlSource::Replica { .. }
        | HtmlSource::Image { .. }
        | HtmlSource::Text { .. }
        | HtmlSource::Document { .. }
        | HtmlSource::Pdf { .. }
        | HtmlSource::Unreadable { .. } => {}
    }
    let flags = &page.flags;
    let set = [
        (flags.navigation, "--navigation"),
        (flags.javascript, "--js"),
        (flags.accept_files, "--accept-files"),
        (flags.chromeless, "--chromeless"),
        (flags.persistent, "--persistent"),
        (flags.browse, "--browse"),
    ];
    arguments.extend(set.iter().filter(|(on, _)| *on).map(|(_, flag)| (*flag).to_owned()));
    if let Some(color) = &page.background_color {
        arguments.extend(["--background-color".to_owned(), color.clone()]);
    }
    arguments
}

/// What a run answers: the reply's result, or why it failed.
pub(crate) type Answered = Result<ControlResult, String>;

/// One step of a run: not done yet (run it again after the delay), or its answer, boxed as a reply is large.
pub(crate) enum Step<T> {
    Pending(T, Duration),
    Done(Box<Answered>),
}

impl<T> Step<T> {
    fn done(answered: Answered) -> Self {
        Self::Done(Box::new(answered))
    }
}

/// Where a run is.
enum Stage {
    /// The origin is asked whether the parent is attachable there; the create runs once it is.
    Checking {
        answer: Answer,
        listed: String,
        create: OriginLine,
    },
    Creating(Answer),
    /// The origin is listed until the created session is attachable.
    Waiting {
        created: String,
        deadline: Instant,
        reason: String,
        read: Option<Answer>,
    },
    /// A created page companion is being attached.
    Page {
        created: String,
        attach: Box<PageAttach>,
    },
}

/// One remote companion being created and attached (upstream's `createRemoteCompanion`).
pub(crate) struct CompanionFlow {
    request: RemoteCompanionRequest,
    host: String,
    /// The app the remote row was attached from, which every line of the flow goes to.
    peer: RemotePeer,
    /// The row the companion lands under: the remote row, or its parent for a companion row.
    parent: Uuid,
    select: bool,
    stage: Stage,
    /// A progress line not shown yet.
    progress: Option<String>,
    /// The origin session the request names.
    target: String,
    /// The origin group a failure leaves the child to; its host's followers wait while the create runs
    /// ([`Core::hold_companion_follow`]).
    hold: Option<super::follow::OriginKey>,
    /// The session the origin created, once it named one, and the parent its reply says it went under.
    created: Option<(String, Option<String>)>,
}

/// Where an origin's page goes here (upstream's `RemotePageSpot`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PageSpot {
    /// Under this top-level row attached from that machine.
    Companion(Uuid),
    /// A top-level row of `destination` in window `window`, a named one added only once the page was handed over.
    Root { window: Uuid, destination: Destination },
    /// In this page row, restored before its page arrived.
    Existing(Uuid),
}

/// One attachment of a page session of another machine being shown here (upstream's `attachRemotePage`).
#[derive(Debug, Clone)]
pub(crate) struct PageAttach {
    origin_session: String,
    host: String,
    spot: PageSpot,
    /// The origin's endpoint and session name, which let a companion attached later find this row as its parent.
    origin: Option<RemoteOrigin>,
    peer: RemotePeer,
    select: bool,
    /// The row already showing this companion answers the attach instead of a second one. Only the two attaches that
    /// can race for one new companion set it, a headless origin's handover and this machine's own create; a
    /// `live attach` of a shown page shows it again, as upstream's does.
    reuse_shown: bool,
    /// The restored rows that waited for the host when the attach was asked for ([`AttachRequest::waited`]).
    waited: Vec<Uuid>,
    /// The origin's companions of a page root, listed when it was attached: the row's baseline.
    companions: Option<Vec<String>>,
    answer: Answer,
}

impl PageAttach {
    /// The attach of a page root, with the companions the attach-time listing of `remote` names as its baseline.
    pub(crate) fn listing_companions(self, remote: &ControlRemoteSession) -> Self {
        Self {
            companions: remote
                .companions
                .as_ref()
                .map(|members| members.iter().map(|member| member.id.clone()).collect()),
            ..self
        }
    }

    /// The attach as `request` asked for it, which began with the listing before the page was asked for.
    pub(super) fn asked_by(self, request: &AttachRequest) -> Self {
        Self {
            waited: request.waited.clone(),
            ..self
        }
    }

    /// The answer of a follower's page attach, once it arrived.
    pub(crate) fn handover(&self) -> Option<PageHandover> {
        take_answer(&self.answer).map(|result| page_handover(&result, &self.host, self.peer))
    }

    /// The row the page goes under; `None` for a top-level page and a row that is here already.
    fn parent(&self) -> Option<Uuid> {
        match self.spot {
            PageSpot::Companion(parent) => Some(parent),
            PageSpot::Root { .. } | PageSpot::Existing(_) => None,
        }
    }

    /// This attach answers with a row already showing its companion ([`PageAttach::reuse_shown`]).
    fn reusing_shown(self) -> Self {
        Self {
            reuse_shown: true,
            ..self
        }
    }
}

/// A control request waiting on `flow`.
pub(crate) fn drive(flow: CompanionFlow, after: Duration) -> Dispatched {
    Dispatched::Pending {
        after,
        resume: Box::new(move |core: &mut Core| match core.step_companion(flow) {
            Step::Pending(flow, after) => drive(flow, after),
            Step::Done(outcome) => Dispatched::done((*outcome).map_err(ControlError::rejected)),
        }),
    }
}

fn drive_page(attach: PageAttach) -> Dispatched {
    Dispatched::Pending {
        after: POLL,
        resume: Box::new(move |core: &mut Core| match core.step_page_attach(attach) {
            Step::Pending(attach, _) => drive_page(attach),
            Step::Done(outcome) => Dispatched::done((*outcome).map_err(ControlError::rejected)),
        }),
    }
}

/// `live.attach HOST ID` of a page (upstream's `attachRemotePageRow`): a top-level page as a row of the request's
/// destination workspace (the window's current one by default), a page companion under the one row here, in that
/// window, showing its parent from the same origin.
pub(crate) fn begin_page_row_attach(
    core: &mut Core,
    remote: &ControlRemoteSession,
    tree: &ControlRemoteTree,
    request: &AttachRequest,
) -> Dispatched {
    let host = request.host.as_str();
    let window = match Resolver::new(core.library()).open_placement_window(request.window.as_deref()) {
        Ok(window) => window,
        Err(error) => return Dispatched::done(Err(error)),
    };
    let spot = match page_row_spot(core, window, remote, tree, request) {
        Ok(spot) => spot,
        Err(error) => return Dispatched::done(Err(ControlError::rejected(error))),
    };
    let origin = RemoteOrigin {
        host: host.to_owned(),
        endpoint: tree.endpoint.clone(),
        session_name: remote.name.clone(),
    };
    match core.start_page_attach(&remote.id, host, spot, Some(origin), request.select) {
        Ok(attach) => drive_page(attach.listing_companions(remote).asked_by(request)),
        Err(error) => Dispatched::done(Err(ControlError::rejected(error))),
    }
}

fn page_row_spot(
    core: &Core,
    window: Uuid,
    remote: &ControlRemoteSession,
    tree: &ControlRemoteTree,
    request: &AttachRequest,
) -> Result<PageSpot, String> {
    let host = request.host.as_str();
    if remote.parent.is_none() {
        let destination = core
            .attach_destination(window, request.workspace.as_ref())
            .map_err(|error| error.to_string())?;
        return Ok(PageSpot::Root { window, destination });
    }
    let rows = matching_parent_rows(core, window, host, remote.parent.as_deref(), &tree.endpoint);
    match rows[..] {
        [parent] => Ok(PageSpot::Companion(parent)),
        [] => Err(format!("attach the page's parent session from {host} first")),
        _ => Err("more than one row here shows the page's parent".to_owned()),
    }
}

/// Top-level rows in this destination window showing exactly this origin parent.
pub(super) fn matching_parent_rows(
    core: &Core,
    window: Uuid,
    host: &str,
    parent: Option<&str>,
    endpoint: &ngterm_proto::ControlLiveEndpoint,
) -> Vec<Uuid> {
    core.library()
        .store(window)
        .map(|store| {
            store
                .sessions()
                .filter(|row| row.parent_id().is_none() && row.remote_host() == Some(host))
                .filter(|row| {
                    row.remote_presentation().is_some_and(|state| {
                        let binding = &state.binding;
                        Some(binding.remote_session_id.as_str()) == parent
                            && binding.origin.as_ref().map(|origin| &origin.endpoint) == Some(endpoint)
                    })
                })
                .map(crate::model::Session::id)
                .collect()
        })
        .unwrap_or_default()
}

/// What the origin's create said: the created session's id, or why there is none.
fn created(
    result: &RemoteCommandResult,
    (host, peer): (&str, RemotePeer),
    request: &RemoteCompanionRequest,
) -> Result<String, String> {
    if result.refused_arguments() {
        return Err(request.refused_by_old_cli(host, peer));
    }
    if reply_of(result).is_some_and(|reply| reply.refuses_unknown(request.command())) {
        return Err(peer::too_old(peer, host, FOR_COMPANIONS));
    }
    origin_created(result, host, COMPANION_NOUN)
}

/// A host's answer when asked for one of its pages (upstream's `RemotePageHandover`).
pub(crate) enum PageHandover {
    /// The handed-over page and the origin session its host says it belongs under.
    Page(Box<PresentationPage>, Option<String>),
    Refused(String),
    /// A host whose app predates page companions.
    TooOld(String),
    /// No reply at all, which says nothing about the page.
    Unanswered(String),
    /// A handover the host made over a connection that then failed.
    Interrupted(String),
}

/// What the origin handed over for one attachment of its page companion.
fn handed_page(
    result: &RemoteCommandResult,
    host: &str,
    peer: RemotePeer,
) -> Result<(PresentationPage, Option<String>), String> {
    match page_handover(result, host, peer) {
        PageHandover::Page(page, parent) => Ok((*page, parent)),
        PageHandover::Refused(reason)
        | PageHandover::TooOld(reason)
        | PageHandover::Unanswered(reason)
        | PageHandover::Interrupted(reason) => Err(reason),
    }
}

/// [`handed_page`]'s answer told apart, as a follower settles each kind its own way.
fn page_handover(result: &RemoteCommandResult, host: &str, peer: RemotePeer) -> PageHandover {
    let too_old = || PageHandover::TooOld(peer::too_old(peer, host, "for page companions"));
    if result.refused_arguments() {
        return too_old();
    }
    // upstream decodes the page with the rest of the reply, so a page that won't decode makes it no answer
    let decoded = reply_of(result).and_then(|reply| {
        let page = reply.result.as_ref().and_then(|result| result.companion_page.clone());
        match page.map(serde_json::from_value::<PresentationPage>).transpose() {
            Ok(page) => Some((reply, page)),
            Err(_) => None,
        }
    });
    let Some((reply, page)) = decoded else {
        let stderr = result.stderr.trim();
        return PageHandover::Unanswered(if stderr.is_empty() {
            format!("{host} gave no answer")
        } else {
            stderr.to_owned()
        });
    };
    let parent = reply.result.as_ref().and_then(|result| result.parent.clone());
    match page {
        Some(_) if result.status != 0 && reply.ok => {
            PageHandover::Interrupted(format!("the connection to {host} failed after it handed the page over"))
        }
        Some(page) if reply.ok => PageHandover::Page(Box::new(page), parent),
        _ => {
            if reply.refuses_unknown(Command::Session(SessionCmd::CompanionPageAttach)) {
                return too_old();
            }
            PageHandover::Refused(
                reply
                    .error
                    .unwrap_or_else(|| format!("{host} did not hand the page over")),
            )
        }
    }
}

impl Core {
    /// The clock the remote waits are timed by, companions' and text actions' among them (tests advance it).
    pub(super) fn remote_now(&self) -> Instant {
        (self.remote.clock)()
    }

    /// Starts creating `request` under remote row `row` (upstream's `createRemoteCompanion` up to its first ssh
    /// call): the origin is first asked whether the parent is still attachable there, as a binding can outlive an
    /// origin relaunched into fresh shells, where nothing created could be attached.
    ///
    /// # Errors
    ///
    /// The row is not an attached remote row, or its host cannot be handed to ssh.
    pub(crate) fn start_remote_companion(
        &mut self,
        request: RemoteCompanionRequest,
        row: Uuid,
        select: bool,
    ) -> Result<CompanionFlow, String> {
        let store = self.library().store_for_session(row).ok_or(NOT_ATTACHED)?;
        let found = store.session(row).ok_or(NOT_ATTACHED)?;
        let (Some(host), Some(state)) = (found.remote_host(), found.remote_presentation()) else {
            return Err(NOT_ATTACHED.to_owned());
        };
        let origin = state.binding.remote_session_id.clone();
        let parent = store.parent_of(found).unwrap_or(found);
        // the companion lands under the parent, so the parent is what must still be attachable there
        let listed = parent
            .remote_presentation()
            .map_or_else(|| origin.clone(), |state| state.binding.remote_session_id.clone());
        let (host, parent) = (host.to_owned(), parent.id());
        let peer = self.remote_row_peer(row, &host);
        let create = OriginLine::new(
            &host,
            peer,
            &request.arguments(&origin),
            &[] as &[&str],
            request.attaches_pane(),
        )
        .map_err(|_| INVALID_HOST.to_owned())?;
        let answer = super::attach::start_peer_tree_read_within(self, &host, peer, tree_deadline(&host))
            .map_err(|error| error.to_string())?;
        Ok(CompanionFlow {
            progress: Some(format!("creating a companion on {host}…")),
            request,
            host,
            peer,
            parent,
            select,
            stage: Stage::Checking { answer, listed, create },
            target: origin,
            hold: None,
            created: None,
        })
    }

    /// Moves `flow` on by what has arrived; once it is done, the followers of its origin host go on, and a created child
    /// it could not attach is left to the user, so no follower attaches it as well.
    pub(crate) fn step_companion(&mut self, flow: CompanionFlow) -> Step<CompanionFlow> {
        let (hold, host, created) = (flow.hold.clone(), flow.host.clone(), flow.created.clone());
        let step = self.step_companion_stage(flow);
        if let Step::Done(done) = &step
            && let Some(key) = hold
        {
            if let (Err(_), Some((created, under))) = (done.as_ref(), created) {
                self.leave_to_user(&key, &host, &created, under);
            }
            self.release_companion_follow(&key);
        }
        step
    }

    /// Marks `child` handled on every copy of the origin session `under` names, the held group when the origin
    /// named none, so no follower attaches a child an error left to the user.
    fn leave_to_user(&mut self, key: &super::follow::OriginKey, host: &str, child: &str, under: Option<String>) {
        let under = under.unwrap_or_else(|| key.session.clone());
        self.mark_origin_companions_handled(&[child.to_owned()], &under, host, &key.endpoint);
        // the parent can have joined another group meanwhile, whose follower the host hold kept waiting
        self.mark_followers_handled(child, key);
    }

    fn step_companion_stage(&mut self, mut flow: CompanionFlow) -> Step<CompanionFlow> {
        let stage = std::mem::replace(&mut flow.stage, Stage::Creating(Answer::default()));
        match stage {
            Stage::Checking { answer, listed, create } => match take_answer(&answer) {
                None => {
                    flow.stage = Stage::Checking { answer, listed, create };
                    Step::Pending(flow, POLL)
                }
                Some(result) => self.checked(flow, &result, &listed, create),
            },
            Stage::Creating(answer) => match take_answer(&answer) {
                None => {
                    flow.stage = Stage::Creating(answer);
                    Step::Pending(flow, POLL)
                }
                Some(result) => self.created(flow, &result),
            },
            Stage::Waiting {
                created,
                deadline,
                reason,
                read,
            } => self.wait_attachable(flow, created, deadline, reason, read),
            Stage::Page { created, attach } => match self.step_page_attach(*attach) {
                Step::Pending(attach, after) => {
                    flow.stage = Stage::Page {
                        created,
                        attach: Box::new(attach),
                    };
                    Step::Pending(flow, after)
                }
                Step::Done(done) => {
                    Step::done((*done).map_err(|reason| unattached(COMPANION_NOUN, &created, &flow.host, &reason)))
                }
            },
        }
    }

    fn checked(
        &mut self,
        mut flow: CompanionFlow,
        result: &RemoteCommandResult,
        listed: &str,
        create: OriginLine,
    ) -> Step<CompanionFlow> {
        let host = flow.host.clone();
        let tree = match self.apply_listing(&host, read_peer_tree(result, &host)) {
            Ok(tree) => tree,
            Err(error) => return Step::done(Err(error)),
        };
        if !tree.sessions.iter().any(|session| session.id == listed) {
            return Step::done(Err(format!(
                "the session on {host} is not attachable now; nothing was created"
            )));
        }
        // the origin creates under the target's current parent there, which is the group a failure leaves the child to; a
        // target missing from the listing is still in its parent's membership
        let target = flow.target.as_str();
        let group = tree
            .sessions
            .iter()
            .find(|session| session.id == target)
            .and_then(|session| session.parent.clone())
            .or_else(|| {
                tree.sessions
                    .iter()
                    .find(|session| {
                        session
                            .companions
                            .as_ref()
                            .is_some_and(|members| members.iter().any(|member| member.id == target))
                    })
                    .map(|session| session.id.clone())
            })
            .unwrap_or_else(|| listed.to_owned());
        match run_off_thread(&self.remote.runner, create, after_connect(&host, COMPANION_DEADLINE)) {
            Some(answer) => {
                let key = super::follow::OriginKey::new(&host, &tree.endpoint, &group);
                flow.hold = Some(self.hold_companion_follow(key));
                flow.stage = Stage::Creating(answer);
                Step::Pending(flow, POLL)
            }
            None => Step::done(Err(format!("the remote command failed on {host}"))),
        }
    }

    fn created(&mut self, mut flow: CompanionFlow, result: &RemoteCommandResult) -> Step<CompanionFlow> {
        let host = flow.host.clone();
        let created = match created(result, (&host, flow.peer), &flow.request) {
            Ok(created) => created,
            Err(error) => {
                // a full receipt with a failed transport names a child that is the user's to attach
                if let (Some(key), Some(child)) = (flow.hold.clone(), super::origin_replies::receipt_id(result)) {
                    self.leave_to_user(&key, &host, &child, super::origin_replies::reply_parent(result));
                }
                return Step::done(Err(error));
            }
        };
        let reply_parent = super::origin_replies::reply_parent(result);
        flow.created = Some((created.clone(), reply_parent.clone()));
        flow.progress = Some("attaching the companion…".to_owned());
        if matches!(flow.request, RemoteCompanionRequest::Page(_)) {
            // a page is attachable as soon as it exists, so there is nothing to wait for
            let origin = self.companion_origin(flow.parent, &created);
            let spot = PageSpot::Companion(flow.parent);
            return match self.start_page_attach(&created, &host, spot, origin, flow.select) {
                // a headless origin's handover of the same companion may attach it first
                Ok(attach) => {
                    let attach = attach.reusing_shown();
                    flow.stage = Stage::Page {
                        created,
                        attach: Box::new(attach),
                    };
                    Step::Pending(flow, POLL)
                }
                Err(reason) => {
                    if let Some(key) = flow.hold.clone() {
                        self.leave_to_user(&key, &host, &created, reply_parent);
                    }
                    Step::done(Err(unattached(COMPANION_NOUN, &created, &host, &reason)))
                }
            };
        }
        flow.stage = Stage::Waiting {
            created,
            deadline: self.remote_now() + after_connect(&host, READY_BUDGET),
            reason: NOT_ATTACHABLE.to_owned(),
            read: None,
        };
        Step::Pending(flow, Duration::ZERO)
    }

    /// Lists the origin until the created session shows up attachable, then attaches it under the parent (upstream's
    /// `attachCreatedCompanion`). The parent's window and group are read again after every wait, as the row may have
    /// moved or closed meanwhile.
    fn wait_attachable(
        &mut self,
        mut flow: CompanionFlow,
        created: String,
        deadline: Instant,
        mut reason: String,
        read: Option<Answer>,
    ) -> Step<CompanionFlow> {
        let host = flow.host.clone();
        let fail = |reason: &str| Step::done(Err(unattached(COMPANION_NOUN, &created, &host, reason)));
        let Some(answer) = read else {
            let remaining = deadline.saturating_duration_since(self.remote_now());
            if remaining.is_zero() {
                return fail(&reason);
            }
            let within = remaining.min(tree_deadline(&host));
            let answer = match super::attach::start_peer_tree_read_within(self, &host, flow.peer, within) {
                Ok(answer) => answer,
                Err(error) => return fail(&error.to_string()),
            };
            flow.stage = Stage::Waiting {
                created,
                deadline,
                reason,
                read: Some(answer),
            };
            return Step::Pending(flow, POLL);
        };
        let Some(result) = take_answer(&answer) else {
            flow.stage = Stage::Waiting {
                created,
                deadline,
                reason,
                read: Some(answer),
            };
            return Step::Pending(flow, POLL);
        };
        let listed = self.apply_listing(&host, read_peer_tree(&result, &host));
        let remote = match &listed {
            Ok(tree) => tree.sessions.iter().find(|session| session.id == created),
            Err(error) => {
                reason.clone_from(error);
                None
            }
        };
        let (Ok(tree), Some(remote)) = (&listed, remote) else {
            flow.stage = Stage::Waiting {
                created,
                deadline,
                reason,
                read: None,
            };
            return Step::Pending(flow, PAUSE);
        };
        Step::done(
            self.attach_created(&flow, remote, tree)
                .map_err(|reason| created_not_attached(&created, &host, reason)),
        )
    }

    fn attach_created(
        &mut self,
        flow: &CompanionFlow,
        remote: &ControlRemoteSession,
        tree: &ControlRemoteTree,
    ) -> Result<ControlResult, NotAttached> {
        // a parent moved under another session during the wait takes the companion into that group
        let parent = self.group_root_of(flow.parent);
        let placement = Placement::under(self.library(), parent, flow.select)
            .ok_or_else(|| NotAttached::Failed(PARENT_CLOSED.to_owned()))?;
        if self.shown_outside_group(remote, tree, &flow.host, placement.parent) {
            return Err(NotAttached::ShownOutsideGroup);
        }
        let attached = self
            .attach_remote_session(remote, tree, &flow.host, placement)
            .map_err(|error| NotAttached::Failed(error.to_string()))?;
        if let Some(tint) = flow.request.tint()
            && let Some(id) = attached.id.as_deref().and_then(frames::parse_uuid)
            && let Some(store) = self.library_mut().store_for_session_mut(id)
        {
            store.set_session_tint(Some(tint), id);
        }
        Ok(attached)
    }

    // MARK: - a page companion's attachment

    /// Asks `host` for one attachment of its page session `origin_session`, to show at `spot` here; `origin` binds
    /// the row to the origin's endpoint.
    ///
    /// # Errors
    ///
    /// The host cannot be handed to ssh, or no thread could run the call.
    pub(crate) fn start_page_attach(
        &mut self,
        origin_session: &str,
        host: &str,
        spot: PageSpot,
        origin: Option<RemoteOrigin>,
        select: bool,
    ) -> Result<PageAttach, String> {
        // a companion's origin is its parent's own, so the parent's peer and the origin's are one
        let peer = origin
            .as_ref()
            .map_or_else(|| peer::peer_of(host), |origin| origin.endpoint.peer());
        let line = OriginLine::page_attach(host, peer, origin_session).map_err(|_| INVALID_HOST.to_owned())?;
        let answer = run_off_thread(&self.remote.runner, line, after_connect(host, COMPANION_DEADLINE))
            .ok_or_else(|| format!("the remote command failed on {host}"))?;
        Ok(PageAttach {
            origin_session: origin_session.to_owned(),
            host: host.to_owned(),
            spot,
            origin,
            peer,
            select,
            reuse_shown: false,
            waited: Vec::new(),
            companions: None,
            answer,
        })
    }

    pub(crate) fn step_page_attach(&mut self, attach: PageAttach) -> Step<PageAttach> {
        match take_answer(&attach.answer) {
            None => Step::Pending(attach, POLL),
            Some(result) => Step::done(
                handed_page(&result, &attach.host, attach.peer)
                    .and_then(|(page, parent)| self.show_origin_page(&attach, &page, parent.as_deref())),
            ),
        }
    }

    /// Shows the page `host` handed over as a row at the attach's spot (the rest of upstream's `attachRemotePage`);
    /// the row carries the origin's page session, so New Companion on it has that machine make one there. `handed_under`
    /// is the origin session the handover says the page belongs under.
    pub(super) fn show_origin_page(
        &mut self,
        attach: &PageAttach,
        page: &PresentationPage,
        handed_under: Option<&str>,
    ) -> Result<ControlResult, String> {
        let attach = &self.aimed_now(attach);
        if let PageSpot::Existing(row) = attach.spot
            && let Some(shown) = self.shown_page(row)
        {
            return Ok(self.answer_with_restored_page(attach, row, shown));
        }
        let host = attach.host.as_str();
        self.check_origin_page(host, page)?;
        if let Some(parent) = attach.parent() {
            if self.library().store_for_session(parent).is_none() {
                return Err(PARENT_CLOSED.to_owned());
            }
            // the origin's handover and this machine's own create can both attach the same companion
            if attach.reuse_shown
                && let Some(shown) = self.shown_page_companion(parent, &attach.origin_session)
            {
                return Ok(self.reuse_page_companion(attach, shown));
            }
        }
        let (origin, overlay) = replica_page::handed_over_overlay(page, attach.peer)
            .ok_or_else(|| "the page cannot be shown here".to_owned())?;
        let serve = page_serve_command(host, attach.peer, &page.token)
            .map_err(|_| format!("the page cannot be reached on {host}"))?;
        let local = overlay.id;
        let seed = ReplicaPageSeed {
            overlay,
            background_color: page.background_color.clone(),
            remote_session_id: Some(attach.origin_session.clone()),
        };
        let row = self.place_origin_page(attach, seed)?;
        let restored = matches!(attach.spot, PageSpot::Existing(_));
        if let Some(store) = self.library_mut().store_for_session_mut(row) {
            let binding = RemoteBinding::new(
                attach.origin_session.clone(),
                HashMap::new(),
                None,
                attach.origin.clone(),
            );
            if restored {
                store.rebind_restored_page(binding, row);
            } else {
                store.bind_remote(binding, row);
            }
        }
        // its outcome is the other machine's, copied in when that machine ends the page; a close here dismisses it
        self.register_page_outcome(local);
        self.follow_companion_replica(local, row, origin, host, &serve);
        self.follow_page_row(attach, row, local, handed_under);
        if restored {
            return Ok(self.answer_with_restored_page(attach, row, local));
        }
        Ok(ControlResult {
            page_id: Some(uuid_string(local)),
            parent: attach.parent().map(uuid_string),
            ..ControlResult::id(uuid_string(row))
        })
    }

    fn answer_with_restored_page(&mut self, attach: &PageAttach, row: Uuid, page: Uuid) -> ControlResult {
        ControlResult {
            page_id: Some(uuid_string(page)),
            ..self.reuse_attached_row(row, attach.select)
        }
    }

    /// The page that row `row` shows.
    fn shown_page(&self, row: Uuid) -> Option<Uuid> {
        self.library().held_session(row)?.overlay.page().map(|page| page.id)
    }

    /// `attach` as it goes now: a restored row of this page answers it before a new row would, and keeps the companions
    /// it handled.
    fn aimed_now(&self, attach: &PageAttach) -> PageAttach {
        let mut attach = attach.clone();
        if !matches!(attach.spot, PageSpot::Existing(_))
            && let Some(row) =
                self.restored_page_row(&attach.waited, (&attach.host, attach.peer), &attach.origin_session)
        {
            attach.spot = PageSpot::Existing(row);
            attach.companions = None;
        }
        attach
    }

    /// A page root takes its listed companions as handled and observes its origin's membership; a page companion is
    /// handled on every copy of the origin session the handover names as its parent.
    fn follow_page_row(&mut self, attach: &PageAttach, row: Uuid, local: Uuid, handed_under: Option<&str>) {
        // a restored companion keeps what it and its group handled
        if matches!(attach.spot, PageSpot::Existing(_)) && self.library().parent_of_session(row).is_some() {
            return;
        }
        if attach.parent().is_none() {
            if let Some(companions) = &attach.companions
                && let Some(store) = self.library_mut().store_for_session_mut(row)
            {
                store.baseline_companions(companions.iter().map(String::as_str), row);
            }
            self.start_remote_presentation(row);
            return;
        }
        let (Some(handed_under), Some(origin)) = (handed_under, attach.origin.as_ref()) else {
            return;
        };
        if self.page_channel_open(local) {
            let endpoint = origin.endpoint.clone();
            self.mark_origin_companions_handled(
                std::slice::from_ref(&attach.origin_session),
                handed_under,
                &attach.host,
                &endpoint,
            );
        }
    }

    /// Whether this machine can show `page` from `host`: never one on that machine's loopback, only with web views
    /// that run, and a persistent one only with a usable browser store.
    fn check_origin_page(&self, host: &str, page: &PresentationPage) -> Result<(), String> {
        replica_page::refuse_origin_loopback(host, page)?;
        let web = self.html_host().filter(|web| web.web_views_unavailable().is_none());
        let Some(web) = web else {
            return Err("pages are not shown on this machine".to_owned());
        };
        replica_page::refuse_unusable_store(web, page)
    }

    /// Adds the row showing `seed` at the attach's spot, read only now: the ssh wait lets the parent row, the window
    /// or the workspace close.
    fn place_origin_page(&mut self, attach: &PageAttach, seed: ReplicaPageSeed) -> Result<Uuid, String> {
        let home = self.library().home().to_owned();
        let refused = |refusal: ReplicaPageRefusal| {
            refusal
                .message(|failure| crate::commands::overlay_page::open_failure(failure, None))
                .to_owned()
        };
        match attach.spot {
            PageSpot::Companion(parent) => {
                let parent = self.group_root_of(parent);
                self.library_mut()
                    .store_for_session_mut(parent)
                    .ok_or(PARENT_CLOSED)?
                    .add_replica_page_companion(parent, seed, attach.select, &home)
                    .map_err(refused)
            }
            PageSpot::Existing(row) => self
                .library_mut()
                .store_for_session_mut(row)
                .ok_or(ROW_CLOSED)?
                .fill_replica_page(row, seed)
                .map_err(refused),
            PageSpot::Root {
                window,
                ref destination,
            } => {
                let name = attach.origin.as_ref().map(|origin| origin.session_name.clone());
                let open = self.library().is_open(window);
                let store = self
                    .library_mut()
                    .store_mut(window)
                    .filter(|_| open)
                    .ok_or(DESTINATION_CLOSED)?;
                let workspace = destination
                    .workspace(store, attach.select)
                    .map_err(|error| error.to_string())?;
                store.workspace(workspace).ok_or(DESTINATION_CLOSED)?;
                store
                    .add_replica_page_root(
                        ReplicaPageRoot {
                            workspace,
                            host: attach.host.clone(),
                            name,
                        },
                        seed,
                        attach.select,
                        &home,
                    )
                    .map_err(refused)
            }
        }
    }

    /// The top-level row of `row`'s group now: the row itself, or its parent once it joined another group.
    fn group_root_of(&self, row: Uuid) -> Uuid {
        self.library()
            .store_for_session(row)
            .map_or(row, |store| store.group_root(row))
    }

    /// The origin of a companion `session` of remote row `parent`: the parent's endpoint, under the companion's name.
    fn companion_origin(&self, parent: Uuid, session: &str) -> Option<RemoteOrigin> {
        let found = self.library().held_session(parent)?;
        let origin = found.remote_presentation()?.binding.origin.as_ref()?;
        Some(RemoteOrigin {
            session_name: session.to_owned(),
            ..origin.clone()
        })
    }

    /// The row here already showing the origin's page companion `origin_session` under `parent`, and its page.
    fn shown_page_companion(&self, parent: Uuid, origin_session: &str) -> Option<(Uuid, Uuid)> {
        let store = self.library().store_for_session(parent)?;
        store.companions(parent).into_iter().find_map(|row| {
            let bound = row
                .remote_presentation()
                .is_some_and(|state| state.binding.remote_session_id == origin_session);
            let page = row
                .overlay
                .page()
                .filter(|_| bound && row.content() == SessionContent::Page)?;
            Some((row.id(), page.id))
        })
    }

    /// Answers an attach of a page companion already shown here with that row, selected when the attach asked to be.
    fn reuse_page_companion(&mut self, attach: &PageAttach, (row, page): (Uuid, Uuid)) -> ControlResult {
        if attach.select
            && let Some(store) = self.library_mut().store_for_session_mut(row)
        {
            store.select_session(Some(row));
        }
        ControlResult {
            page_id: Some(uuid_string(page)),
            parent: attach.parent().map(uuid_string),
            ..ControlResult::id(uuid_string(row))
        }
    }

    // MARK: - a headless origin's handover

    /// Attaches under row `row` the page companion its origin created and handed over (this build's
    /// `companion.page`), unless it is shown here or on its way already. A remote window's row ignores it: its catalog
    /// lists and claims that page as a page row. A failure is reported, never retried: the group's `live attach`
    /// attaches it later.
    pub(crate) fn attach_handed_companion(&mut self, row: Uuid, companion: &PresentationCompanion) {
        let origin_session = companion.session.as_str();
        let pending = self
            .remote
            .viewer
            .handed_companions
            .iter()
            .any(|attach| attach.parent() == Some(row) && attach.origin_session == origin_session);
        if pending || self.shown_page_companion(row, origin_session).is_some() {
            return;
        }
        let host = self
            .library()
            .held_session(row)
            .filter(|found| found.parent_id().is_none())
            .filter(|found| {
                !found
                    .remote_presentation()
                    .is_some_and(|state| state.binding.catalog_owned)
            })
            .and_then(|found| found.remote_host())
            .map(str::to_owned);
        let Some(host) = host else {
            return;
        };
        let origin = self.companion_origin(row, origin_session);
        match self.start_page_attach(origin_session, &host, PageSpot::Companion(row), origin, false) {
            Ok(attach) => self.remote.viewer.handed_companions.push(attach.reusing_shown()),
            Err(reason) => self.handed_companion_failed(row, &host, &reason),
        }
    }

    /// Moves every handed-over page companion's attach on.
    pub(crate) fn advance_handed_companions(&mut self) {
        for attach in std::mem::take(&mut self.remote.viewer.handed_companions) {
            let (row, host) = (attach.parent(), attach.host.clone());
            match self.step_page_attach(attach) {
                Step::Pending(attach, _) => self.remote.viewer.handed_companions.push(attach),
                Step::Done(done) => {
                    if let (Err(reason), Some(row)) = (*done, row) {
                        self.handed_companion_failed(row, &host, &reason);
                    }
                }
            }
        }
    }

    fn handed_companion_failed(&mut self, row: Uuid, host: &str, reason: &str) {
        tracing::info!(%row, host, reason, "a page companion from the origin was not shown");
        self.post_app_banner(
            format!("remote-page-companion-{row}"),
            "Page Companion",
            format!("Could not show a page companion from {host}: {reason}"),
        );
    }

    /// The page of row `row` ended on `host` (the channel's end): its outcome there becomes the view's, then the row
    /// closes; a row parked by a soft close is made final instead, as Undo would bring back a page that ended
    /// (upstream's `channel.onClose` and `settleRemotePageOutcome`). An unreadable answer leaves the close's dismissal.
    pub(crate) fn page_companion_ended(&mut self, local: Uuid, row: Uuid, origin: Uuid, host: &str) {
        let argv = self
            .page_outcome_pending(local)
            .then(|| {
                let peer = self.remote_row_peer(row, host);
                control_command(
                    host,
                    peer,
                    &["session", "overlay", "result", "--page", &uuid_string(origin)],
                )
                .ok()
            })
            .flatten();
        let answer = argv.and_then(|argv| run_off_thread(&self.remote.runner, argv, tree_deadline(host)));
        match answer {
            Some(answer) => self.remote.viewer.page_endings.push(PageEnding { local, row, answer }),
            None => self.close_ended_page_companion(local, row),
        }
    }

    /// Settles the page endings whose outcome read arrived.
    pub(crate) fn settle_page_endings(&mut self) {
        let endings = std::mem::take(&mut self.remote.viewer.page_endings);
        for ending in endings {
            let Some(result) = take_answer(&ending.answer) else {
                self.remote.viewer.page_endings.push(ending);
                continue;
            };
            let outcome = reply_of(&result).and_then(|reply| reply.result?.page_outcome);
            self.settle_page_outcome(ending.local, outcome.as_ref());
            self.close_ended_page_companion(ending.local, ending.row);
        }
    }

    fn close_ended_page_companion(&mut self, local: Uuid, row: Uuid) {
        if self.library_mut().close_html_overlay(local) {
            return;
        }
        if let Some(window) = self.library().window_holding_session(row)
            && let Some(store) = self.library_mut().store_mut(window)
        {
            store.finalize_pending_close_of_session(row);
        }
    }

    // MARK: - the GUI

    /// New Companion or Duplicate as Companion (`action`) on remote row `session` of window `window` (upstream's
    /// `AppActions.createRemoteCompanion`): the origin creates it, the two ssh waits and a failure show in a HUD over
    /// the row, and the remote tick moves it on. Whether anything changed.
    pub(crate) fn begin_gui_remote_companion(
        &mut self,
        request: RemoteCompanionRequest,
        window: Uuid,
        session: Uuid,
        action: &'static str,
    ) -> bool {
        let mut gui = GuiCompanion {
            action,
            window,
            session,
            owned_hud: None,
            due: Instant::now(),
            flow: None,
        };
        match self.start_remote_companion(request, session, true) {
            Ok(flow) => {
                gui.flow = Some(flow);
                self.show_companion_progress(&mut gui);
                self.remote.viewer.companion_flows.push(gui);
            }
            Err(reason) => self.gui_companion_failed(&mut gui, &reason),
        }
        true
    }

    /// Moves every GUI companion run on whose wait is over.
    pub(crate) fn advance_companion_flows(&mut self, now: Instant) {
        let runs = std::mem::take(&mut self.remote.viewer.companion_flows);
        for mut gui in runs {
            if gui.due > now {
                self.remote.viewer.companion_flows.push(gui);
                continue;
            }
            let Some(flow) = gui.flow.take() else {
                continue;
            };
            match self.step_companion(flow) {
                Step::Pending(flow, after) => {
                    gui.flow = Some(flow);
                    gui.due = now + after;
                    self.show_companion_progress(&mut gui);
                    self.remote.viewer.companion_flows.push(gui);
                }
                Step::Done(done) => match *done {
                    Ok(_) => {
                        self.close_companion_hud(&mut gui);
                        self.note_user_activity(gui.session);
                    }
                    Err(reason) => self.gui_companion_failed(&mut gui, &reason),
                },
            }
        }
    }

    fn show_companion_progress(&mut self, gui: &mut GuiCompanion) {
        let Some(text) = gui.flow.as_mut().and_then(|flow| flow.progress.take()) else {
            return;
        };
        let panel = ActionPanel {
            action: gui.action,
            window: gui.window,
            session: gui.session,
        };
        if let Some(opened) = self.open_action_hud(&panel, &text, PanelKind::Progress, gui.owned_hud) {
            gui.owned_hud = Some(opened);
        }
    }

    /// The panel this run opened closes, never one another caller posted meanwhile.
    fn close_companion_hud(&mut self, gui: &mut GuiCompanion) {
        if let Some(owned) = gui.owned_hud.take() {
            self.close_owned_hud(gui.session, owned);
        }
    }

    /// A timed error panel over the row, else a banner (upstream's `RemoteAttachHud.fail`).
    fn gui_companion_failed(&mut self, gui: &mut GuiCompanion, reason: &str) {
        tracing::info!(action = gui.action, reason, "a remote companion was not created");
        let panel = ActionPanel {
            action: gui.action,
            window: gui.window,
            session: gui.session,
        };
        if self
            .open_action_hud(&panel, reason, PanelKind::Error, gui.owned_hud)
            .is_some()
        {
            return;
        }
        self.close_companion_hud(gui);
        self.action_failed(gui.action, gui.window, None, reason);
    }
}

/// A page companion's page that ended on its origin, waiting for that machine's outcome before its row closes.
pub(crate) struct PageEnding {
    local: Uuid,
    row: Uuid,
    answer: Answer,
}

/// A GUI companion run and its panel.
pub(crate) struct GuiCompanion {
    action: &'static str,
    window: Uuid,
    session: Uuid,
    /// The slot generation of the panel this run opened.
    owned_hud: Option<u64>,
    /// When the run is moved on next.
    due: Instant,
    flow: Option<CompanionFlow>,
}

#[cfg(test)]
#[path = "companions_tests.rs"]
mod tests;
