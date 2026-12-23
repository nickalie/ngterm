//! `live.attach` and File ▸ Attach Remote (upstream's `attachRemoteSession` in `ControlServer+Zmx.swift` and
//! `AppActions+RemoteAttach.swift`): a local session attached to one of another machine's live sessions, each pane an
//! ssh into the origin's live session, marked remote. It stays out of the snapshot's tree; the snapshot lists it apart,
//! so the next launch shows it at once and attaches it again ([`super::restored`]).
//!
//! The remote is resolved again before anything is created, so a session gone since the list was taken fails rather
//! than handing back a fresh shell wearing its name; everything that can fail is checked before the model is touched.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use ngterm_proto::command::SessionCmd;
use ngterm_proto::{
    Args, Command, ControlLiveEndpoint, ControlPickOutcome, ControlRemoteSession, ControlRemoteTree, ControlResult,
    PickItem, Request, Response,
};
use uuid::Uuid;

use super::attach_scope::{AttachScope, sidebar_order};
use super::attach_workspace::{AttachWorkspace, Destination};
use super::frames;
use super::origin_replies::{is_pickable, pickable_sessions, read_remote_tree};
use super::origin_sessions::{CreateRun, NEW_SESSION, NEW_SESSION_ID};
use super::peer::RemotePeer;
use super::remotes::{RemoteEntry, diagnostics_banner_body};
use super::ssh::attach_pane_command;
use super::this_machine::SelfCheck;
use super::tree::{self, RemoteCommandResult};
use super::viewer::{Answer, run_listing_off_thread, run_tree_off_thread, take_answer};
use crate::Core;
use crate::commands::Outcome;
use crate::dispatch::Dispatched;
use crate::error::ControlError;
use crate::live::lead::LeadAttachment;
use crate::modal::{MAX_PICK_ITEMS, PendingPick};
use crate::model::{AppStore, NewSession, RemoteBinding, RemoteOrigin, SplitAxis, WindowLibrary};
use crate::pane_env::uuid_string;
use crate::resolve::{Resolver, trimmed};

/// How often a waiting `live.attach` checks for the far side's answer.
const ATTACH_POLL: Duration = Duration::from_millis(50);
/// How long an attach's error HUD stays up (upstream's `remoteAttachErrorSeconds`).
pub(super) const ERROR_SECONDS: f64 = 5.0;
/// A progress panel is timed, so a soft-closed session drops it (upstream's `remoteAttachProgressSeconds`).
pub(super) const PROGRESS_SECONDS: f64 = 30.0;
/// The id of the session picker's Attach All row, which a far session's upper-case UUID never equals.
const ATTACH_ALL_ID: &str = "attach-all";
/// The session picker's rows that are not sessions and not the hint: Attach All and New Session, whose places the
/// picker's cap keeps.
const ACTION_ROWS: usize = 2;
/// The id of the session picker's row saying why agterm there lists nothing.
const NOT_LIVE_ID: &str = "agterm-not-live";
/// How long that row's panel stays up once chosen: its text is long.
const HINT_SECONDS: f64 = 12.0;
/// Why a picker did not open after an ssh wait.
pub(super) const PICKER_BUSY: &str = "another picker or dialog is open in this window";

pub(crate) const SHOWN_OUTSIDE_GROUP: &str = "shown here in a row outside this group";

/// Starts reading `host`'s attachable sessions off the main thread.
///
/// # Errors
///
/// `invalid host`: the host is not echoed, as it is refused for carrying control characters a terminal would print.
pub(crate) fn start_tree_read(core: &Core, host: &str) -> Result<Answer, ControlError> {
    start_tree_read_within(core, host, tree::tree_deadline(host))
}

/// [`start_tree_read`] given `deadline` to answer.
///
/// # Errors
///
/// As [`start_tree_read`].
pub(crate) fn start_tree_read_within(core: &Core, host: &str, deadline: Duration) -> Result<Answer, ControlError> {
    tree::validate(host).map_err(|_| ControlError::rejected("invalid host"))?;
    run_tree_off_thread(&core.remote.runner, host, deadline)
        .ok_or_else(|| ControlError::rejected(format!("the remote command failed on {host}")))
}

/// [`start_tree_read`] for a place that shows `host`'s sessions: an agterm there that lists none is asked why
/// ([`super::not_live`]).
///
/// # Errors
///
/// As [`start_tree_read`].
pub(crate) fn start_listing_read(core: &Core, host: &str) -> Result<Answer, ControlError> {
    tree::validate(host).map_err(|_| ControlError::rejected("invalid host"))?;
    run_listing_off_thread(&core.remote.runner, host, tree::tree_deadline(host))
        .ok_or_else(|| ControlError::rejected(format!("the remote command failed on {host}")))
}

/// [`start_tree_read_within`] of `peer`'s own listing on `host`, as a bound row's flow reads it: another app answering
/// `host` meanwhile is never read as the row's app.
///
/// # Errors
///
/// As [`start_tree_read`].
pub(crate) fn start_peer_tree_read_within(
    core: &Core,
    host: &str,
    peer: super::peer::RemotePeer,
    deadline: Duration,
) -> Result<Answer, ControlError> {
    tree::validate(host).map_err(|_| ControlError::rejected("invalid host"))?;
    run_tree_off_thread(&core.remote.runner, &super::peer::pinned(host, peer), deadline)
        .ok_or_else(|| ControlError::rejected(format!("the remote command failed on {host}")))
}

/// Starts `live.attach HOST SESSION [--window] [--no-select] [--workspace | --workspace-name [--create-workspace]]` (upstream's dispatcher arm): no `active` default, as the target names a
/// session on another machine, and a target with control characters is refused before it can reach an error message.
pub(crate) fn begin_attach(core: &mut Core, request: &Request) -> Dispatched {
    let args = request.args.as_ref();
    let Some(host) = trimmed(args.and_then(|args| args.host.as_deref())).map(str::to_owned) else {
        return Dispatched::done(Err(ControlError::rejected("live.attach requires a host")));
    };
    let Some(session) = trimmed(request.target.as_deref()).map(str::to_owned) else {
        return Dispatched::done(Err(ControlError::rejected("live.attach requires a remote session")));
    };
    if !tree::is_plain(&session) {
        return Dispatched::done(Err(ControlError::rejected(tree::INVALID_REMOTE_SESSION)));
    }
    let window = trimmed(args.and_then(|args| args.window.as_deref())).map(str::to_owned);
    let select = args.and_then(|args| args.no_select) != Some(true);
    let workspace = match super::attach_workspace::parse(args) {
        Ok(workspace) => workspace,
        Err(error) => return Dispatched::done(Err(error)),
    };
    match start_tree_read(core, &host) {
        Ok(answer) => poll_attach(
            answer,
            AttachRequest {
                waited: core.rows_waiting_for_host(&host),
                host,
                session,
                window,
                select,
                workspace,
            },
        ),
        Err(error) => Dispatched::done(Err(error)),
    }
}

/// One attach as asked.
#[derive(Debug, Clone)]
pub(crate) struct AttachRequest {
    pub(crate) host: String,
    pub(crate) session: String,
    pub(crate) window: Option<String>,
    /// Whether the row it makes is selected; `--no-select` leaves the window's selection as it was.
    pub(crate) select: bool,
    /// Where a row that stands alone goes instead of the window's current workspace.
    pub(crate) workspace: Option<AttachWorkspace>,
    /// The restored rows that waited for the host as it was asked: a page row among them that shows the session answers
    /// it ([`Core::restored_page_row`]).
    pub(crate) waited: Vec<Uuid>,
}

fn poll_attach(answer: Answer, request: AttachRequest) -> Dispatched {
    Dispatched::Pending {
        after: ATTACH_POLL,
        resume: Box::new(move |core: &mut Core| match take_answer(&answer) {
            Some(result) => core.attach_answered(&result, &request),
            None => poll_attach(answer, request),
        }),
    }
}

/// Where an attached row goes (upstream's `RemotePlacement`): a workspace of a window, or under `parent`, a remote row
/// of the same host, at `at`.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Placement {
    pub(crate) window: Uuid,
    pub(crate) workspace: Uuid,
    pub(crate) at: Option<usize>,
    pub(crate) parent: Option<Uuid>,
    pub(crate) select: bool,
}

impl Placement {
    /// At the end of `parent`'s group, in whichever window holds it; `None` when no row can take a companion there.
    pub(crate) fn under(library: &WindowLibrary, parent: Uuid, select: bool) -> Option<Self> {
        let window = library.window_holding_session(parent)?;
        let place = library.store(window)?.remote_companion_place(parent)?;
        Some(Self {
            window,
            workspace: place.workspace,
            at: Some(place.index),
            parent: Some(parent),
            select,
        })
    }
}

impl Core {
    /// `live.attach` once its host's list arrived: a page attaches through [`super::companions`], a top-level page as a
    /// top-level row and a page companion under the one row here showing its parent; a terminal companion joins its unique matching parent in this window.
    fn attach_answered(&mut self, result: &RemoteCommandResult, request: &AttachRequest) -> Dispatched {
        match self.apply_listing(&request.host, read_remote_tree(result, &request.host)) {
            Ok(tree) => self.attach_listed(&tree, request),
            Err(error) => Dispatched::done(Err(ControlError::rejected(error))),
        }
    }

    /// [`Core::attach_answered`] over a listing already read.
    pub(crate) fn attach_listed(&mut self, remote_tree: &ControlRemoteTree, request: &AttachRequest) -> Dispatched {
        let remote_tree = remote_tree.listing(&request.session);
        let page = remote_tree
            .sessions
            .iter()
            .find(|candidate| candidate.id == request.session && candidate.content.as_deref() == Some("page"));
        match page {
            Some(page) => super::companions::begin_page_row_attach(self, page, remote_tree, request),
            None => Dispatched::done(self.attach_from(remote_tree, request)),
        }
    }

    /// Creates the local session attached to `request`'s remote session once its host's list arrived (upstream's
    /// `attachRemoteSession`).
    pub(crate) fn finish_attach(&mut self, result: &RemoteCommandResult, request: &AttachRequest) -> Outcome {
        let remote_tree = self
            .apply_listing(&request.host, read_remote_tree(result, &request.host))
            .map_err(ControlError::rejected)?;
        self.attach_from(remote_tree.listing(&request.session), request)
    }

    fn attach_from(&mut self, remote_tree: &ControlRemoteTree, request: &AttachRequest) -> Outcome {
        let host = request.host.as_str();
        // by id only: names are mutable and not unique, and `live tree` prints the id for exactly this hand-off
        let remote = remote_tree
            .sessions
            .iter()
            .find(|candidate| candidate.id == request.session)
            .ok_or_else(|| ControlError::rejected(format!("no attachable session {} on {host}", request.session)))?;
        let window = Resolver::new(self.library()).open_placement_window(request.window.as_deref())?;
        let rows = super::companions::matching_parent_rows(
            self,
            window,
            host,
            remote.parent.as_deref(),
            &remote_tree.endpoint,
        );
        let under = match rows.as_slice() {
            [parent] => Placement::under(self.library(), *parent, request.select),
            _ => None,
        };
        if let Some(placement) = under {
            return self.attach_remote_session(remote, remote_tree, host, placement);
        }
        let destination = self.attach_destination(window, request.workspace.as_ref())?;
        self.attach_standalone(remote, remote_tree, host, (window, &destination), request.select)
    }

    /// Attaches `remote` as a row of its own in `destination` of `window`, adding a named destination only after
    /// `prepare_attach` passed, so a shown or unaddressable session adds none.
    pub(crate) fn attach_standalone(
        &mut self,
        remote: &ControlRemoteSession,
        remote_tree: &ControlRemoteTree,
        host: &str,
        (window, destination): (Uuid, &Destination),
        select: bool,
    ) -> Outcome {
        let prepared = match self.prepare_attach(remote, remote_tree, host, select, RowLead::Claim)? {
            Prepared::Shown(result) => return Ok(*result),
            Prepared::New(prepared) => prepared,
        };
        let store = self.library_mut().store_mut(window).ok_or(ControlError::NoOpenWindow)?;
        let workspace = destination.workspace(store, select)?;
        let placement = Placement {
            window,
            workspace,
            at: None,
            parent: None,
            select,
        };
        self.create_attached_row(remote, remote_tree, host, *prepared, placement)
    }

    /// The row here that already shows the origin session, in whichever window holds it: a second row would run a
    /// second presentation stream and post every origin notification twice.
    pub(super) fn reuse_attached_row(&mut self, row: Uuid, select: bool) -> ControlResult {
        let window = self.library().window_holding_session(row);
        let parent = self.library().parent_of_session(row);
        if select && let Some(window) = window {
            if self.library().active_window_id() != Some(window) {
                self.request_window(crate::WindowRequest::Raise(window));
                self.take_frontmost(window);
            }
            if let Some(store) = self.library_mut().store_mut(window) {
                store.select_session(Some(row));
            }
            self.request_pane_focus(row);
        }
        ControlResult {
            parent: parent.map(uuid_string),
            ..ControlResult::id(uuid_string(row))
        }
    }

    /// Attaches `remote` as a companion of `placement`'s parent: a row outside that group that already shows it
    /// refuses, as that row cannot also be the parent's member.
    pub(crate) fn attach_remote_companion(
        &mut self,
        remote: &ControlRemoteSession,
        remote_tree: &ControlRemoteTree,
        host: &str,
        placement: Placement,
    ) -> Outcome {
        if self.shown_outside_group(remote, remote_tree, host, placement.parent) {
            return Err(ControlError::rejected(SHOWN_OUTSIDE_GROUP));
        }
        self.attach_remote_session(remote, remote_tree, host, placement)
    }

    /// Whether a row here already shows `remote` and that row is not under `parent`.
    pub(crate) fn shown_outside_group(
        &self,
        remote: &ControlRemoteSession,
        remote_tree: &ControlRemoteTree,
        host: &str,
        parent: Option<Uuid>,
    ) -> bool {
        self.rows_attached_from(host, &remote_tree.endpoint)
            .get(&remote.id)
            .is_some_and(|&row| self.library().parent_of_session(row) != parent)
    }

    /// Creates the local row for `remote`, one session of `remote_tree`, where `placement` says, and binds its panes
    /// (upstream's `attach(_:from:host:placement:)`). Everything that can fail is checked before the model is touched;
    /// `{id, parent}`. A session a row here already shows answers with that row, wherever it is.
    pub(crate) fn attach_remote_session(
        &mut self,
        remote: &ControlRemoteSession,
        remote_tree: &ControlRemoteTree,
        host: &str,
        placement: Placement,
    ) -> Outcome {
        self.attach_remote_session_with(remote, remote_tree, host, placement, RowLead::Claim)
    }

    /// [`Core::attach_remote_session`] taking the lead as `lead` says.
    pub(crate) fn attach_remote_session_with(
        &mut self,
        remote: &ControlRemoteSession,
        remote_tree: &ControlRemoteTree,
        host: &str,
        placement: Placement,
        lead: RowLead<'_>,
    ) -> Outcome {
        match self.prepare_attach(remote, remote_tree, host, placement.select, lead)? {
            Prepared::Shown(result) => Ok(*result),
            Prepared::New(prepared) => self.create_attached_row(remote, remote_tree, host, *prepared, placement),
        }
    }

    /// Every check of an attach that needs no placement: the row here already showing `remote`, or its panes'
    /// commands.
    fn prepare_attach(
        &mut self,
        remote: &ControlRemoteSession,
        remote_tree: &ControlRemoteTree,
        host: &str,
        select: bool,
        lead: RowLead<'_>,
    ) -> Result<Prepared, ControlError> {
        if let Some(&row) = self.rows_attached_from(host, &remote_tree.endpoint).get(&remote.id) {
            return Ok(Prepared::Shown(Box::new(self.reuse_attached_row(row, select))));
        }
        let (left, right) = panes_by_role(remote)
            .ok_or_else(|| ControlError::rejected(format!("{host} reported panes ngterm cannot address")))?;
        let leads = (
            lead.attachment(&left),
            lead.attachment(right.as_deref().unwrap_or_default()),
        );
        let command =
            |daemon: &str, lead: &LeadAttachment| attach_pane_command(host, &remote_tree.endpoint, daemon, Some(lead));
        let unaddressable = || ControlError::rejected(format!("{host} reported a session ngterm cannot address"));
        let primary = command(&left, &leads.0).map_err(|_| unaddressable())?;
        let split = right
            .as_deref()
            .map(|daemon| command(daemon, &leads.1))
            .transpose()
            .map_err(|_| unaddressable())?;
        Ok(Prepared::New(Box::new(PreparedRow {
            left,
            right,
            primary,
            split,
            leads,
        })))
    }

    /// Creates the row [`Core::prepare_attach`] checked, where `placement` says, and binds its panes.
    fn create_attached_row(
        &mut self,
        remote: &ControlRemoteSession,
        remote_tree: &ControlRemoteTree,
        host: &str,
        prepared: PreparedRow,
        placement: Placement,
    ) -> Outcome {
        let PreparedRow {
            left,
            right,
            primary,
            split,
            leads,
        } = prepared;
        // the LOCAL working directory, not the remote one: a path on the far side may not exist here
        let home = self.library().home().to_owned();
        let store = self
            .library_mut()
            .store_mut(placement.window)
            .ok_or(ControlError::NoOpenWindow)?;
        let created = store
            .add_session(
                placement.workspace,
                NewSession {
                    command: Some(primary),
                    name: Some(remote.name.clone()),
                    wait: true,
                    remote_host: Some(host.to_owned()),
                    remote_session_id: Some(remote.id.clone()),
                    at: placement.at,
                    select: placement.select,
                    parent: placement.parent,
                    ..NewSession::at_cwd(home)
                },
            )
            .ok_or_else(|| ControlError::rejected("could not create the session"))?;
        let daemons = install_panes(store, created, &left, right.as_deref(), split, remote);
        if let Some(session) = store.session_mut(created) {
            session.launch.attach_bridge =
                crate::attach_bridge::launch_nonce(&remote_tree.endpoint, &leads.0).map(str::to_owned);
            session.split_launch.attach_bridge =
                crate::attach_bridge::launch_nonce(&remote_tree.endpoint, &leads.1).map(str::to_owned);
        }
        let origin = RemoteOrigin {
            host: host.to_owned(),
            endpoint: remote_tree.endpoint.clone(),
            session_name: remote.name.clone(),
        };
        let identities: Vec<Uuid> = daemons.keys().copied().collect();
        let mut binding = RemoteBinding::new(remote.id.clone(), daemons, remote_tree.presentation, Some(origin));
        binding.origin_headless = remote_tree.headless == Some(true);
        store.bind_remote(binding, created);
        let primary_identity = store.session(created).map(|session| session.pane_identity);
        for identity in identities {
            let lead = if Some(identity) == primary_identity {
                leads.0.clone()
            } else {
                leads.1.clone()
            };
            self.live.leads.begin(identity, lead, false);
        }
        if let Some(members) = &remote.companions
            && let Some(store) = self.library_mut().store_mut(placement.window)
        {
            store.baseline_companions(members.iter().map(|member| member.id.as_str()), created);
        }
        if let Some(parent) = &remote.parent {
            self.mark_origin_companions_handled(std::slice::from_ref(&remote.id), parent, host, &remote_tree.endpoint);
        }
        // the row's created event fired before the binding existed; seeded first, so no list beats it
        self.start_remote_presentation(created);
        // a session attached by any path takes over the row a relaunch saved for it, so closing it forgets it
        self.forget_saved_remote_session(host, &remote.id);
        if placement.select {
            tracing::info!(%host, session = %remote.id, "attached remote row selected");
            self.request_pane_focus(created);
        }
        Ok(ControlResult {
            parent: placement.parent.map(uuid_string),
            ..ControlResult::id(uuid_string(created))
        })
    }
}

/// What [`Core::prepare_attach`] found.
enum Prepared {
    /// A row here already shows the session; its answer.
    Shown(Box<ControlResult>),
    New(Box<PreparedRow>),
}

/// The checked parts of a row to create: its daemons, their attach commands and leads.
struct PreparedRow {
    left: String,
    right: Option<String>,
    primary: String,
    split: Option<String>,
    leads: (LeadAttachment, LeadAttachment),
}

/// The left and the optional right daemon, by role and never by position: a payload with two lefts or no left fails
/// rather than quietly becoming one pane, or the wrong one.
fn panes_by_role(remote: &ControlRemoteSession) -> Option<(String, Option<String>)> {
    let mut roles: HashMap<&str, &str> = HashMap::new();
    for pane in &remote.panes {
        if !matches!(pane.pane.as_str(), "left" | "right") || roles.insert(&pane.pane, &pane.daemon).is_some() {
            return None;
        }
    }
    let left = roles.get("left")?;
    Some(((*left).to_owned(), roles.get("right").map(|right| (*right).to_owned())))
}

/// Gives the new session its split when the remote has one, and returns the daemon each local pane attaches to.
fn install_panes(
    store: &mut AppStore,
    created: Uuid,
    left: &str,
    right: Option<&str>,
    split: Option<String>,
    remote: &ControlRemoteSession,
) -> HashMap<Uuid, String> {
    if let Some(split) = split
        && let Some(session) = store.session_mut(created)
    {
        session.split_launch.command = Some(split);
        session.split_launch.wait = true;
        let axis = remote
            .split_axis
            .as_deref()
            .and_then(SplitAxis::from_wire)
            .unwrap_or_default();
        store.set_split_visibility(created, true, Some(axis));
        // a new split focuses its right pane; an attached session opens on its left one
        if let Some(session) = store.session_mut(created) {
            session.split.focused = false;
        }
    }
    let Some(session) = store.session(created) else {
        return HashMap::new();
    };
    let mut daemons = HashMap::from([(session.pane_identity, left.to_owned())]);
    if let (Some(right), Some(local)) = (right, session.split_pane_identity) {
        daemons.insert(local, right.to_owned());
    }
    daemons
}

// MARK: - File ▸ Attach Remote

/// How an attached row's panes take the lead.
#[derive(Debug, Clone, Copy)]
pub(crate) enum RowLead<'a> {
    /// The user asked for the session here: its panes claim the lead.
    Claim,
    /// No claim (a row its origin's membership brought in, or one a relaunch attaches again), each pane taking back
    /// the lead saved for its origin's live session, by name, from a leader that only filled the vacancy.
    Reclaim(Option<&'a std::collections::BTreeMap<String, String>>),
}

impl RowLead<'_> {
    /// The attachment of the pane on the origin's live session `daemon`.
    fn attachment(self, daemon: &str) -> LeadAttachment {
        match self {
            Self::Claim => LeadAttachment::new(true),
            Self::Reclaim(saved) => LeadAttachment::reclaiming(saved.and_then(|saved| saved.get(daemon)).cloned()),
        }
    }
}

/// Where one Attach Remote is.
#[derive(Debug)]
pub(super) enum Step {
    /// The window's picker asks which configured machine to attach from.
    ChoosingHost { pick: String },
    /// The machine's sessions are being listed.
    Listing { host: String, answer: Answer },
    /// The window's picker asks which session.
    ChoosingSession(ChoosingSession),
    /// The chosen session is being attached; its label names it in the progress panel.
    Attaching { request: AttachRequest, answer: Answer },
    /// A selected parent attaches its freshly discovered companion group.
    AttachingGroup(super::group_attach::GroupRun),
    /// The machine is being listed again for Attach All, so what attaches is what it offers now; `unattached` is what
    /// the picker's row counted.
    AttachingAll {
        host: String,
        answer: Answer,
        unattached: usize,
    },
    /// The machine creates a session, which attaches here once it is attachable ([`super::origin_sessions`]).
    CreatingSession(CreateRun),
    /// New Remote Session's picker asks which configured machine; the row goes to `destination`, taken at the start.
    ChoosingNewSessionHost {
        pick: String,
        destination: super::session_new_run::Destination,
    },
    /// New Remote Session runs ([`super::session_new_run`]).
    NewRemoteSession(Box<super::session_new_run::NewRemoteRun>),
}

/// The session picker of one Attach Remote, open over the host's listing.
#[derive(Debug)]
pub(super) struct ChoosingSession {
    host: String,
    /// The app that answered the listing, which a New Session is asked of.
    peer: super::peer::RemotePeer,
    pick: String,
    parents: HashSet<String>,
    /// Why the host's agterm lists no session ([`super::not_live::hint`]), which its own row says.
    hint: Option<String>,
    /// The sessions listed that no row here shows, which the Attach All row counts.
    unattached: usize,
}

/// What an action's HUD shows: how long it stays, whether it spins, and whether a later action's panel may cover it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PanelKind {
    Progress,
    Hint,
    Error,
}

impl PanelKind {
    fn hide_after(self) -> f64 {
        match self {
            Self::Progress => PROGRESS_SECONDS,
            Self::Hint => HINT_SECONDS,
            Self::Error => ERROR_SECONDS,
        }
    }
}

/// Where an action's HUD goes: over `session` in `window`, its message headed by `action`.
pub(super) struct ActionPanel<'a> {
    pub(super) action: &'a str,
    pub(super) window: Uuid,
    pub(super) session: Uuid,
}

/// A File menu action that asks for a host, waiting until the hosts are checked for this machine.
#[derive(Debug)]
pub(crate) enum HostMenu {
    Attach {
        window: Uuid,
        scope: AttachScope,
    },
    NewSession {
        window: Uuid,
        destination: super::session_new_run::Destination,
    },
    OpenWindow {
        window: Uuid,
    },
}

impl HostMenu {
    fn window(&self) -> Uuid {
        match self {
            Self::Attach { window, .. } | Self::NewSession { window, .. } | Self::OpenWindow { window } => *window,
        }
    }
}

/// One File ▸ Attach Remote (upstream's `attachRemote` task with its `RemoteAttachHud`) or a remote row's New Session
/// or Duplicate Session in progress.
#[derive(Debug)]
pub(crate) struct AttachFlow {
    pub(super) window: Uuid,
    /// What its panels are headed by.
    pub(super) action: &'static str,
    /// Which of the machine's sessions its picker offers.
    scope: AttachScope,
    /// The session the progress and error panels go over: the window's selection when File ▸ Attach Remote started, the
    /// clicked row for a row's New Session or Duplicate Session.
    hud_session: Option<Uuid>,
    /// The slot generation of the panel this flow opened; one another caller posted meanwhile is not its to close.
    owned_hud: Option<u64>,
    pub(super) step: Step,
}

impl AttachFlow {
    /// A flow in `window` with its panels over `hud_session`, its first step yet to be set.
    pub(super) fn new(window: Uuid, hud_session: Option<Uuid>) -> Self {
        Self {
            window,
            action: AttachScope::All.action(),
            scope: AttachScope::All,
            hud_session,
            owned_hud: None,
            step: Step::ChoosingHost { pick: String::new() },
        }
    }

    fn scoped(window: Uuid, hud_session: Option<Uuid>, scope: AttachScope) -> Self {
        Self {
            action: scope.action(),
            scope,
            ..Self::new(window, hud_session)
        }
    }
}

/// What an Attach All did: the rows it made, and why the others were not made.
#[derive(Debug, Default)]
struct AttachAllReport {
    attached: usize,
    failures: Vec<String>,
    /// Whether a row of its own was selected already: only the first is.
    selected: bool,
}

/// The sessions Attach All attaches, parents before their companions so each companion finds its parent's row: what
/// `tree` offers that `rows` does not show yet. It attaches no page: a page companion has no row to go under, and a
/// top-level page is picked on its own.
fn attach_all_sessions<'a>(tree: &'a ControlRemoteTree, rows: &HashMap<String, Uuid>) -> Vec<&'a ControlRemoteSession> {
    pickable_sessions(tree)
        .into_iter()
        .filter(|session| !rows.contains_key(&session.id))
        .collect()
}

/// One remote session as a picker row: its name, then where it lives, its context, its cwd and what runs in it, and
/// the far node's status for the row's trailing glyph (upstream's `remotePickItem`).
fn pick_item(session: &ControlRemoteSession) -> PickItem {
    let programs: Vec<String> = session
        .panes
        .iter()
        .filter_map(|pane| pane.foreground.as_ref()?.first())
        .map(|program| program.rsplit('/').next().unwrap_or(program).to_owned())
        .collect();
    let parts = [
        session.place_label(),
        session.context.clone().unwrap_or_default(),
        session.cwd.clone(),
        programs.join(" | "),
    ];
    let subtitle: Vec<&str> = parts
        .iter()
        .map(String::as_str)
        .filter(|part| !part.is_empty())
        .collect();
    PickItem {
        id: session.id.clone(),
        label: session.name.clone(),
        subtitle: Some(subtitle.join("  ·  ")),
        status: session.status.clone(),
        status_color: session.status_color.clone(),
        status_shape: session.status_shape.clone(),
    }
}

/// The sessions of one app's answer a picker offers: a top-level page attaches as a group, but a page companion
/// attaches only under its parent's row, which the picker has no place for.
fn pickable(app: &ControlRemoteTree) -> impl Iterator<Item = &ControlRemoteSession> {
    app.sessions
        .iter()
        .filter(|session| is_pickable(session) || session.parent.is_none())
}

/// What the Attach All row says of the `count` listed sessions no row here shows.
fn unattached_subtitle(count: usize) -> String {
    match count {
        0 => "all sessions are attached here".to_owned(),
        1 => "1 session not attached here".to_owned(),
        _ => format!("{count} sessions not attached here"),
    }
}

/// The picker's row saying `hint`: its first clause over the rest, as the rows truncate; choosing it shows it whole.
fn hint_item(hint: &str) -> PickItem {
    let (label, subtitle) = hint.split_once(": ").unwrap_or((hint, ""));
    PickItem {
        id: NOT_LIVE_ID.to_owned(),
        label: label.to_owned(),
        subtitle: (!subtitle.is_empty()).then(|| subtitle.to_owned()),
        ..PickItem::default()
    }
}

/// One app's sessions as picker rows in the sidebar's order, a companion under its parent's name, each naming `marked`
/// when the host's other app is listed beside it.
fn app_items(app: &ControlRemoteTree, marked: Option<RemotePeer>) -> Vec<PickItem> {
    let names: HashMap<&str, &str> = pickable(app).map(|row| (row.id.as_str(), row.name.as_str())).collect();
    sidebar_order(pickable(app).collect())
        .into_iter()
        .map(|session| {
            let mut item = pick_item(session);
            if let Some(parent) = session.parent.as_deref().and_then(|id| names.get(id)) {
                item.label = format!("{parent} › {}", session.name);
            }
            if let Some(peer) = marked {
                let detail = item.subtitle.take().unwrap_or_default();
                item.subtitle = Some(format!("{}  ·  {detail}", peer.name()));
            }
            item
        })
        .collect()
}

/// Every offered session of the host as picker rows: ngterm's before the other app's, each of those naming its app.
fn listed_items(tree: &ControlRemoteTree) -> Vec<PickItem> {
    tree.apps()
        .flat_map(|app| {
            let named = tree.beside.is_some().then(|| app.endpoint.peer());
            app_items(app, named.filter(|peer| *peer != RemotePeer::Ngterm))
        })
        .collect()
}

impl Core {
    /// The `remotes.conf` of the config directory, beside `keymap.conf` (upstream's `remotesURL`).
    #[must_use]
    pub fn remotes_path(&self) -> PathBuf {
        self.config_dir().join("remotes.conf")
    }

    /// The file the remotes state reads, which the frontend watches; it moves with the config directory.
    #[must_use]
    pub fn watched_remotes_path(&self) -> &Path {
        self.remote.remotes.path()
    }

    /// The hosts other than this machine that `remotes.conf` listed at its last read; an unreadable file reads as none.
    #[must_use]
    pub fn configured_remotes(&self) -> &[RemoteEntry] {
        self.remote.remotes.others()
    }

    /// Finds with `check` which hosts of `remotes.conf` are this machine, from now on; without one none is. Settle
    /// afterwards: the answer comes with a remote tick.
    pub fn set_self_check(&mut self, check: SelfCheck) {
        self.remote.remotes.set_self_check(check);
    }

    /// Whether `menu` can ask for its host now: its window takes UI actions and the hosts are checked for this machine.
    /// While the check runs, `menu` waits for it in place of an earlier one of its window, and
    /// [`Core::advance_host_menus`] then runs it through this gate again.
    pub(super) fn host_menu_ready(&mut self, menu: HostMenu) -> bool {
        let window = menu.window();
        if !self.ui_actions_enabled(window) {
            return false;
        }
        // upstream resumes the oldest first, whose picker then refuses the one the user chose last
        self.remote.host_menus.retain(|waiting| waiting.window() != window);
        let settled = self.remote.remotes.settled();
        if !settled {
            self.remote.host_menus.push(menu);
        }
        settled
    }

    /// Publishes the hosts whose check ended, then runs the menu actions that waited for it.
    pub(crate) fn advance_host_menus(&mut self) {
        if !self.remote.remotes.settled() {
            return;
        }
        for menu in std::mem::take(&mut self.remote.host_menus) {
            match menu {
                HostMenu::Attach { window, scope } => self.attach_remote_scoped(window, scope),
                HostMenu::NewSession { window, destination } => self.new_remote_session_at(window, destination),
                HostMenu::OpenWindow { window } => self.open_remote_window_menu(window),
            }
        }
    }

    /// The launch step: reads `remotes.conf` and posts its problems banner when the file is already broken, as
    /// upstream's scene task does. Commit afterwards.
    pub fn load_remotes_at_launch(&mut self) {
        self.repoint_remotes();
        let count = self.remote.remotes.issue_count();
        if count > 0 {
            self.post_remotes_banner(count);
        }
    }

    /// Reads `remotes.conf` again, as the frontend's watch asks on every change of the file or its directory. With
    /// `reporting`, an edit that turned a clean file into one with problems posts the banner, once per such episode.
    /// Settle afterwards: File ▸ Attach Remote follows the entries.
    pub fn refresh_remotes(&mut self, reporting: bool) {
        if let Some(count) = self.remote.remotes.refresh(reporting) {
            self.post_remotes_banner(count);
        }
    }

    /// Points the remotes state at the config directory's file, without a report (upstream's `remotes.watch`).
    pub(crate) fn repoint_remotes(&mut self) {
        let path = self.remotes_path();
        self.remote.remotes.watch(path);
    }

    fn post_remotes_banner(&mut self, count: usize) {
        self.post_app_banner("remotes-diagnostics", "Remotes", diagnostics_banner_body(count));
    }

    /// File ▸ Attach Remote in window `window` (upstream's `attachRemote()`): with one configured machine it lists that
    /// machine's sessions at once, with several the window's picker asks which first. Commit afterwards.
    pub fn attach_remote(&mut self, window: Uuid) {
        self.attach_remote_scoped(window, AttachScope::All);
    }

    /// File ▸ Attach Remote Attention (upstream's `attachRemote(scope: .attention)`): [`Core::attach_remote`], offering
    /// only the sessions that report a status. Commit afterwards.
    pub fn attach_remote_attention(&mut self, window: Uuid) {
        self.attach_remote_scoped(window, AttachScope::Attention);
    }

    fn attach_remote_scoped(&mut self, window: Uuid, scope: AttachScope) {
        if !self.host_menu_ready(HostMenu::Attach { window, scope }) {
            return;
        }
        let remotes = self.configured_remotes().to_vec();
        let Some(first) = remotes.first() else {
            return;
        };
        let hud_session = self.library().store(window).and_then(AppStore::selected_session_id);
        let mut flow = AttachFlow::scoped(window, hud_session, scope);
        if remotes.len() == 1 {
            let host = first.destination.clone();
            self.begin_listing(flow, host);
            return;
        }
        let items = self.remote_host_items();
        let Some(pick) = self.open_internal_pick(window, items, "Attach from which host?") else {
            return;
        };
        flow.step = Step::ChoosingHost { pick };
        self.remote.viewer.attach_flows.push(flow);
    }

    /// The configured machines as a picker's rows.
    pub(super) fn remote_host_items(&self) -> Vec<PickItem> {
        self.configured_remotes()
            .iter()
            .map(|remote| PickItem {
                id: remote.destination.clone(),
                label: remote.label.clone(),
                subtitle: (remote.label != remote.destination).then(|| remote.destination.clone()),
                ..PickItem::default()
            })
            .collect()
    }

    pub(crate) fn open_internal_pick(&mut self, window: Uuid, items: Vec<PickItem>, prompt: &str) -> Option<String> {
        let id = uuid_string(Uuid::new_v4());
        let pick = PendingPick {
            id: id.clone(),
            items,
            prompt: Some(prompt.to_owned()),
            query: None,
            allow_custom: false,
            selection: None,
        };
        self.modals.open_pick(window, pick).ok()?;
        self.sync_modals();
        Some(id)
    }

    /// [`Core::open_internal_pick`] after `flow`'s ssh wait. A picker or dialog that took the window's slot meanwhile
    /// refuses it, which only a banner says: a panel would go over a session that modal covers.
    pub(super) fn open_flow_pick(&mut self, flow: &AttachFlow, items: Vec<PickItem>, prompt: &str) -> Option<String> {
        let pick = self.open_internal_pick(flow.window, items, prompt);
        if pick.is_none() {
            self.action_failed(flow.action, flow.window, None, PICKER_BUSY);
        }
        pick
    }

    fn begin_listing(&mut self, mut flow: AttachFlow, host: String) {
        self.attach_progress(&mut flow, &format!("listing sessions on {host}…"));
        match start_listing_read(self, &host) {
            Ok(answer) => {
                flow.step = Step::Listing { host, answer };
                self.remote.viewer.attach_flows.push(flow);
            }
            Err(error) => self.attach_failed(&mut flow, &format!("{host}: {error}")),
        }
    }

    /// Moves every Attach Remote on: a picker answered, a listing or an attach arrived.
    pub(crate) fn advance_attach_flows(&mut self) {
        let flows = std::mem::take(&mut self.remote.viewer.attach_flows);
        for flow in flows {
            if let Some(flow) = self.advance_attach_flow(flow) {
                self.remote.viewer.attach_flows.push(flow);
            }
        }
    }

    /// One flow's next step; `None` once it ended.
    fn advance_attach_flow(&mut self, mut flow: AttachFlow) -> Option<AttachFlow> {
        match std::mem::replace(&mut flow.step, Step::ChoosingHost { pick: String::new() }) {
            Step::ChoosingHost { pick } => match self.picked(flow.window, &pick) {
                Picked::Waiting => {
                    flow.step = Step::ChoosingHost { pick };
                    Some(flow)
                }
                Picked::Chosen(host, _) => {
                    self.begin_listing(flow, host);
                    None
                }
                Picked::Ended => None,
            },
            Step::Listing { host, answer } => {
                let Some(result) = take_answer(&answer) else {
                    flow.step = Step::Listing { host, answer };
                    return Some(flow);
                };
                self.listed(flow, &host, &result)
            }
            Step::ChoosingSession(choosing) => self.choosing_session(flow, choosing),
            Step::Attaching { request, answer } => {
                let Some(result) = take_answer(&answer) else {
                    flow.step = Step::Attaching { request, answer };
                    return Some(flow);
                };
                match self.finish_attach(&result, &request) {
                    Ok(_) => self.attach_close_hud(&mut flow),
                    Err(error) => self.attach_failed(&mut flow, &error.to_string()),
                }
                None
            }
            Step::AttachingGroup(run) => match super::group_attach::step(self, run) {
                super::group_attach::GroupStep::Pending(run, _) => {
                    flow.step = Step::AttachingGroup(run);
                    Some(flow)
                }
                super::group_attach::GroupStep::Done(reply) => {
                    self.finish_picked_group(&mut flow, &reply);
                    None
                }
            },
            Step::AttachingAll {
                host,
                answer,
                unattached,
            } => {
                let Some(result) = take_answer(&answer) else {
                    flow.step = Step::AttachingAll {
                        host,
                        answer,
                        unattached,
                    };
                    return Some(flow);
                };
                self.finish_attach_all(&mut flow, &host, &result, unattached);
                None
            }
            Step::CreatingSession(run) => self.advance_origin_session(flow, run),
            Step::ChoosingNewSessionHost { pick, destination } => match self.picked(flow.window, &pick) {
                Picked::Waiting => {
                    flow.step = Step::ChoosingNewSessionHost { pick, destination };
                    Some(flow)
                }
                Picked::Chosen(host, _) => self.start_gui_new_remote(flow, host, destination),
                Picked::Ended => None,
            },
            Step::NewRemoteSession(run) => self.advance_gui_new_remote(flow, *run),
        }
    }

    /// The session picker's answer, once it has one.
    fn choosing_session(&mut self, mut flow: AttachFlow, choosing: ChoosingSession) -> Option<AttachFlow> {
        match self.picked(flow.window, &choosing.pick) {
            Picked::Waiting => {
                flow.step = Step::ChoosingSession(choosing);
                Some(flow)
            }
            Picked::Chosen(session, _) if session == NOT_LIVE_ID => {
                self.attach_hint(&mut flow, choosing.hint.as_deref().unwrap_or_default());
                None
            }
            Picked::Chosen(session, _) if session == ATTACH_ALL_ID => {
                self.start_attach_all(flow, choosing.host, choosing.unattached)
            }
            Picked::Chosen(session, _) if session == NEW_SESSION_ID => {
                self.start_origin_session(flow, choosing.host, choosing.peer, None)
            }
            Picked::Chosen(session, label) => {
                let group = choosing.parents.contains(&session);
                self.start_picked_attach(flow, choosing.host, session, &label, group)
            }
            Picked::Ended => None,
        }
    }

    /// The listing arrived: the window's picker asks which session to attach.
    fn listed(&mut self, mut flow: AttachFlow, host: &str, result: &RemoteCommandResult) -> Option<AttachFlow> {
        let remote = match self.apply_listing(host, read_remote_tree(result, host)) {
            Ok(remote) => remote,
            Err(error) => {
                self.attach_failed(&mut flow, &format!("{host}: {error}"));
                return None;
            }
        };
        let hint = super::not_live::hint(&remote);
        let offered: usize = remote.apps().map(|app| pickable(app).count()).sum();
        if flow.scope == AttachScope::Attention {
            return self.attention_listed(flow, host, &remote, hint.as_deref().filter(|_| offered == 0));
        }
        if offered + ACTION_ROWS + usize::from(hint.is_some()) > MAX_PICK_ITEMS {
            self.attach_failed(&mut flow, &format!("{host} offers too many sessions"));
            return None;
        }
        self.attach_close_hud(&mut flow);
        // the window may have closed during the ssh wait, and a picker no window renders would never resolve
        if !self.library().is_open(flow.window) {
            return None;
        }
        let (items, unattached) = self.session_items(&remote, host, hint.as_deref());
        self.ask_which_session(flow, host, &remote, items, (hint, unattached))
    }

    /// The listing arrived for Attach Remote Attention: the picker offers the sessions that report a status and no
    /// action row. With none it says so, or `hint` when that is why the host lists nothing.
    fn attention_listed(
        &mut self,
        mut flow: AttachFlow,
        host: &str,
        remote: &ControlRemoteTree,
        hint: Option<&str>,
    ) -> Option<AttachFlow> {
        let items = super::attach_scope::attention_items(listed_items(remote));
        if items.len() > MAX_PICK_ITEMS {
            self.attach_failed(&mut flow, &format!("{host} offers too many sessions"));
            return None;
        }
        if items.is_empty() {
            if let Some(hint) = hint {
                self.attach_close_hud(&mut flow);
                self.attach_hint(&mut flow, hint);
            } else {
                let text = flow.scope.empty_message(host);
                self.attach_failed(&mut flow, &text);
            }
            return None;
        }
        self.attach_close_hud(&mut flow);
        if !self.library().is_open(flow.window) {
            return None;
        }
        self.ask_which_session(flow, host, remote, items, (None, 0))
    }

    /// Opens `flow`'s session picker over `items`; `hint` and the count of sessions not attached here belong to its
    /// action rows.
    fn ask_which_session(
        &mut self,
        mut flow: AttachFlow,
        host: &str,
        remote: &ControlRemoteTree,
        items: Vec<PickItem>,
        (hint, unattached): (Option<String>, usize),
    ) -> Option<AttachFlow> {
        let pick = self.open_flow_pick(&flow, items, &flow.scope.session_prompt(host))?;
        flow.step = Step::ChoosingSession(ChoosingSession {
            host: host.to_owned(),
            peer: remote.endpoint.peer(),
            pick,
            parents: remote
                .apps()
                .flat_map(pickable)
                .filter(|row| row.parent.is_none())
                .map(|row| row.id.clone())
                .collect(),
            hint,
            unattached,
        });
        Some(flow)
    }

    /// The session picker's rows and the count of listed sessions no row here shows. The actions go first, as the
    /// picker selects the first row on opening and Enter takes it: Attach All, which only attaches, when the host lists
    /// a session, then New Session, then a row saying `hint`, why agterm there lists nothing. The sessions follow,
    /// ngterm's before the other app's on a host that runs both, each of those naming its app. A typed filter ranks the
    /// rows by their labels alone, so a typed session name still selects that session.
    fn session_items(&self, tree: &ControlRemoteTree, host: &str, hint: Option<&str>) -> (Vec<PickItem>, usize) {
        let unattached = tree
            .apps()
            .map(|app| attach_all_sessions(app, &self.rows_attached_from(host, &app.endpoint)).len())
            .sum();
        let sessions = listed_items(tree);
        let mut items = Vec::with_capacity(sessions.len() + ACTION_ROWS + 1);
        if !sessions.is_empty() {
            items.push(PickItem {
                id: ATTACH_ALL_ID.to_owned(),
                label: "Attach All".to_owned(),
                subtitle: Some(unattached_subtitle(unattached)),
                ..PickItem::default()
            });
        }
        items.push(PickItem {
            id: NEW_SESSION_ID.to_owned(),
            label: NEW_SESSION.to_owned(),
            subtitle: Some(format!("create a session on {host} and attach it")),
            ..PickItem::default()
        });
        items.extend(hint.map(hint_item));
        items.extend(sessions);
        (items, unattached)
    }

    /// The rows of every open window attached from `host`'s ngterm at `endpoint`, by the origin's session id.
    pub(super) fn rows_attached_from(&self, host: &str, endpoint: &ControlLiveEndpoint) -> HashMap<String, Uuid> {
        let library = self.library();
        library
            .open_ids()
            .into_iter()
            .filter_map(|window| library.store(window))
            .flat_map(AppStore::sessions)
            .filter(|row| row.remote_host() == Some(host))
            .filter_map(|row| {
                let binding = &row.remote_presentation()?.binding;
                let origin = binding.origin.as_ref()?;
                (origin.endpoint == *endpoint).then(|| (binding.remote_session_id.clone(), row.id()))
            })
            .collect()
    }

    fn start_attach_all(&mut self, mut flow: AttachFlow, host: String, unattached: usize) -> Option<AttachFlow> {
        self.attach_progress(&mut flow, "attaching all sessions…");
        match start_tree_read(self, &host) {
            Ok(answer) => {
                flow.step = Step::AttachingAll {
                    host,
                    answer,
                    unattached,
                };
                Some(flow)
            }
            Err(error) => {
                self.attach_failed(&mut flow, &error.to_string());
                None
            }
        }
    }

    /// The new listing arrived: reports what Attach All left unattached. A partial failure's panel goes over the row
    /// the attach selected, since the one the progress panel went over is out of view by then. With nothing to attach
    /// it reports an error only when the picker's row counted a session: a row that said all are attached did no wrong.
    fn finish_attach_all(
        &mut self,
        flow: &mut AttachFlow,
        host: &str,
        result: &RemoteCommandResult,
        unattached: usize,
    ) {
        let report = match self.apply_listing(host, read_remote_tree(result, host)) {
            Ok(tree) => self.attach_all(&tree, host, flow.window),
            Err(error) => {
                self.attach_failed(flow, &format!("{host}: {error}"));
                return;
            }
        };
        if report.failures.is_empty() {
            if report.attached == 0 && unattached > 0 {
                self.attach_failed(flow, &AttachScope::All.empty_message(host));
            } else {
                self.attach_close_hud(flow);
            }
            return;
        }
        let total = report.attached + report.failures.len();
        let reasons = report.failures.join("; ");
        let text = format!("attached {} of {total} from {host}; {reasons}", report.attached);
        if report.attached == 0 {
            self.attach_failed(flow, &text);
            return;
        }
        tracing::info!(reason = text, "attach all partly failed");
        self.attach_close_hud(flow);
        let selected = self
            .library()
            .store(flow.window)
            .and_then(AppStore::selected_session_id);
        self.action_failed(flow.action, flow.window, selected, &text);
    }

    /// Attaches every session `tree` offers that no row here shows, each app's through its own endpoint: each
    /// companion under its parent's row wherever that row is, the rest in `window`'s current workspace, the first of
    /// those selected.
    fn attach_all(&mut self, tree: &ControlRemoteTree, host: &str, window: Uuid) -> AttachAllReport {
        let mut report = AttachAllReport::default();
        for app in tree.apps() {
            self.attach_all_of(app, host, window, &mut report);
        }
        report
    }

    fn attach_all_of(&mut self, tree: &ControlRemoteTree, host: &str, window: Uuid, report: &mut AttachAllReport) {
        let mut rows = self.rows_attached_from(host, &tree.endpoint);
        for remote in attach_all_sessions(tree, &rows) {
            let parent = remote.parent.as_ref().and_then(|parent| rows.get(parent).copied());
            let under = parent.and_then(|parent| Placement::under(self.library(), parent, false));
            let placement = under.or_else(|| self.workspace_placement(window, !report.selected));
            let attached = placement
                .ok_or(ControlError::NoOpenWindow)
                .and_then(|placement| self.attach_remote_session(remote, tree, host, placement));
            match attached {
                Ok(result) => {
                    report.selected |= under.is_none();
                    report.attached += 1;
                    if let Some(row) = result.id.as_deref().and_then(frames::parse_uuid) {
                        rows.insert(remote.id.clone(), row);
                    }
                }
                Err(error) => report.failures.push(format!("{}: {error}", remote.name)),
            }
        }
    }

    /// A row of its own in `window`'s current workspace; `None` once the window has none.
    pub(super) fn workspace_placement(&self, window: Uuid, select: bool) -> Option<Placement> {
        let workspace = self.library().store(window)?.current_workspace_id()?;
        Some(Placement {
            window,
            workspace,
            at: None,
            parent: None,
            select,
        })
    }

    fn start_picked_attach(
        &mut self,
        mut flow: AttachFlow,
        host: String,
        session: String,
        label: &str,
        group: bool,
    ) -> Option<AttachFlow> {
        if !group {
            return self.start_attach(flow, host, session, label);
        }
        self.attach_progress(&mut flow, &format!("attaching {label}…"));
        let request = AttachRequest {
            waited: self.rows_waiting_for_host(&host),
            host,
            session,
            window: Some(uuid_string(flow.window)),
            select: true,
            workspace: None,
        };
        match super::group_attach::start(self, request) {
            Ok(run) => {
                flow.step = Step::AttachingGroup(run);
                Some(flow)
            }
            Err(error) => {
                self.attach_failed(&mut flow, &error.to_string());
                None
            }
        }
    }

    fn finish_picked_group(&mut self, flow: &mut AttachFlow, reply: &Response) {
        if reply.ok {
            self.attach_close_hud(flow);
            return;
        }
        let parent = reply
            .result
            .as_ref()
            .and_then(|result| result.get("id"))
            .and_then(serde_json::Value::as_str)
            .and_then(frames::parse_uuid);
        let error = reply.error.as_deref().unwrap_or("attach failed");
        if let Some(parent) = parent
            && let Some(window) = self.library().window_holding_session(parent)
        {
            self.attach_close_hud(flow);
            self.action_failed(flow.action, window, Some(parent), error);
        } else {
            self.attach_failed(flow, error);
        }
    }

    fn start_attach(&mut self, mut flow: AttachFlow, host: String, session: String, label: &str) -> Option<AttachFlow> {
        self.attach_progress(&mut flow, &format!("attaching {label}…"));
        match start_tree_read(self, &host) {
            Ok(answer) => {
                flow.step = Step::Attaching {
                    request: AttachRequest {
                        waited: self.rows_waiting_for_host(&host),
                        host,
                        session,
                        window: Some(uuid_string(flow.window)),
                        select: true,
                        workspace: None,
                    },
                    answer,
                };
                Some(flow)
            }
            Err(error) => {
                self.attach_failed(&mut flow, &error.to_string());
                None
            }
        }
    }

    /// Picker `pick`'s answer in window `window`.
    pub(crate) fn picked(&self, window: Uuid, pick: &str) -> Picked {
        let result = self
            .modals
            .controller(window)
            .and_then(|controller| controller.result(pick))
            .or_else(|| self.modals.retained_pick(pick).map(|(_, result)| result));
        match result {
            Some(result) if result.result == ControlPickOutcome::Pending => Picked::Waiting,
            Some(result) if result.result == ControlPickOutcome::Picked => match result.id {
                Some(id) => {
                    let label = result.label.unwrap_or_else(|| id.clone());
                    Picked::Chosen(id, label)
                }
                None => Picked::Ended,
            },
            _ => Picked::Ended,
        }
    }

    // MARK: - the attach's panels

    /// Opens the attach's panel over the session it started from; whether it opened.
    fn attach_open_hud(&mut self, flow: &mut AttachFlow, text: &str, kind: PanelKind) -> bool {
        let Some(session) = flow.hud_session else {
            return false;
        };
        let panel = ActionPanel {
            action: flow.action,
            window: flow.window,
            session,
        };
        let Some(opened) = self.open_action_hud(&panel, text, kind, flow.owned_hud) else {
            return false;
        };
        flow.owned_hud = Some(opened);
        true
    }

    /// Opens `panel`'s HUD saying `text` (upstream's `RemoteAttachHud.open`) over no HUD, the caller's own panel
    /// (`owned`) or an action's error panel; the slot generation of the panel it opened, `None` when none opened.
    pub(super) fn open_action_hud(
        &mut self,
        panel: &ActionPanel<'_>,
        text: &str,
        kind: PanelKind,
        owned: Option<u64>,
    ) -> Option<u64> {
        let session = panel.session;
        if let Some(showing) = self.live_hud(session)
            && owned != Some(showing)
            && self.remote.failed_huds.get(&session) != Some(&showing)
        {
            return None;
        }
        let args = Args {
            message: Some(crate::keymap::failure::message(panel.action, text)),
            spinner: (kind == PanelKind::Progress).then(|| "bar".to_owned()),
            hide_after: Some(kind.hide_after()),
            window: Some(uuid_string(panel.window)),
            ..Args::default()
        };
        let response: Response = self.dispatch(&Request {
            cmd: Command::Session(SessionCmd::HudOpen),
            target: Some(uuid_string(panel.session)),
            args: Some(args),
        });
        if !response.ok {
            return None;
        }
        let opened = self.live_hud(session)?;
        if kind == PanelKind::Error {
            self.remote.failed_huds.insert(session, opened);
        } else {
            self.remote.failed_huds.remove(&session);
        }
        Some(opened)
    }

    /// The slot generation of the HUD `session` shows, `None` when it shows none.
    pub(super) fn live_hud(&self, session: Uuid) -> Option<u64> {
        self.library()
            .store_for_session(session)
            .and_then(|store| store.session(session))
            .filter(|found| found.overlay.hud_active())
            .map(|found| found.overlay.generation)
    }

    /// `action` failed: a timed error panel over `session` in `window`, else a banner (upstream's
    /// `RemoteAttachHud.fail` and its `notifyCommandFailure` fallback).
    pub(crate) fn action_failed(&mut self, action: &str, window: Uuid, session: Option<Uuid>, text: &str) {
        let opened = session.and_then(|session| {
            let panel = ActionPanel {
                action,
                window,
                session,
            };
            self.open_action_hud(&panel, text, PanelKind::Error, None)
        });
        if opened.is_none() {
            self.post_app_banner(
                format!("command-failure:{action}"),
                "Command failed",
                format!("{action} ({text})"),
            );
        }
    }

    pub(super) fn attach_progress(&mut self, flow: &mut AttachFlow, text: &str) {
        self.attach_open_hud(flow, text, PanelKind::Progress);
    }

    /// Closes the panel this flow opened, never one another caller posted meanwhile.
    pub(super) fn attach_close_hud(&mut self, flow: &mut AttachFlow) {
        if let (Some(session), Some(owned)) = (flow.hud_session, flow.owned_hud.take()) {
            self.close_owned_hud(session, owned);
        }
    }

    /// Closes `session`'s panel when it is still the one posted as generation `owned`, never one another caller
    /// posted meanwhile.
    pub(super) fn close_owned_hud(&mut self, session: Uuid, owned: u64) {
        let Some(store) = self.library_mut().store_for_session_mut(session) else {
            return;
        };
        let current = store
            .session(session)
            .filter(|found| found.overlay.hud_active())
            .map(|found| found.overlay.generation);
        if current == Some(owned) {
            store.close_hud(session);
        }
    }

    /// The picker's hint row was chosen: its whole text in a panel over the flow's session, else a banner.
    fn attach_hint(&mut self, flow: &mut AttachFlow, hint: &str) {
        if !self.attach_open_hud(flow, hint, PanelKind::Hint) {
            self.post_app_banner(NOT_LIVE_ID, flow.action, hint);
        }
    }

    /// The attach failed: an error panel over its session, else a banner (upstream's `RemoteAttachHud.fail`).
    pub(super) fn attach_failed(&mut self, flow: &mut AttachFlow, text: &str) {
        tracing::info!(reason = text, "attach remote failed");
        if self.attach_open_hud(flow, text, PanelKind::Error) {
            return;
        }
        self.attach_close_hud(flow);
        self.action_failed(flow.action, flow.window, None, text);
    }
}

/// A picker's answer as a flow reads it.
pub(crate) enum Picked {
    Waiting,
    /// The picked row's id and label.
    Chosen(String, String),
    /// Dismissed, or gone with its window.
    Ended,
}
