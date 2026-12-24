//! A remote window's structural actions on their way to its server (upstream's `RemoteCatalogActions`): each one goes
//! under an operation id and stays marked until its receipt settles it. Applied settles once the catalog reaches the
//! receipt's revision; no change, a refusal or a fence settles at once. A reply this machine never got is settled only
//! by `catalog op`, never by what a snapshot shows, and is never sent again; one the server itself cannot answer stays
//! unknown until the user dismisses it or its row goes.
//!
//! Event-driven, as the rest of the remote window is: the ssh runs go off the main thread, and
//! [`RemoteActions::poll`] takes their answers on the remote tick.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Instant;

use ngterm_proto::command::SessionCmd;
use ngterm_proto::{CatalogReceipt, Command, ControlRemoteOperation, ControlResult, Response};
use serde_json::Value;
use uuid::Uuid;

use super::operation::{RemoteOperation, RemoteOperationTarget};
use super::pool::{NOT_SENT, SshConnectionPool, run_pooled_off_thread};
use super::stream::{CatalogState, CatalogStream};
use crate::catalog::frames::CatalogSnapshot;
use crate::catalog::operations::{CatalogPosition, outcome};
use crate::html::HtmlSource;
use crate::model::PENDING_CLOSE_GRACE;
use crate::pane_env::uuid_string;
use crate::remote::origin_line::{ACCEPT_FILES, MARKDOWN_COMPANION, MARKDOWN_PAGE, OriginLine};
use crate::remote::origin_replies::COMPANION_DEADLINE;
use crate::remote::peer;
use crate::remote::tree::{RemoteCommandResult, RemoteCommandRunner};
use crate::remote::viewer::{Answer, take_answer};

/// What the window's connection offers an action: its server, whether the stream is up, and the catalog it shows.
#[derive(Clone, Copy)]
pub(crate) struct Link<'a> {
    pub host: &'a str,
    pub connected: bool,
    pub catalog: Option<&'a CatalogSnapshot>,
}

/// What `stream` offers an action.
pub(crate) fn link(stream: &CatalogStream) -> Link<'_> {
    Link {
        host: stream.host(),
        connected: *stream.state() == CatalogState::Connected,
        catalog: stream.catalog(),
    }
}

/// An operation with what it was decided on: the catalog position and, for a pane action, the session's panes as the
/// window showed them, so a change that arrives before it is sent cannot retarget it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Prepared {
    pub operation: RemoteOperation,
    sent: CatalogPosition,
    panes: Option<Vec<Uuid>>,
    /// The session's scratch identity, or `none`, when the operation replaces it.
    scratch: Option<String>,
    /// The window's selected row when the operation was asked for.
    pub selection: Option<Uuid>,
    /// The row whose split this operation shows where it had none, which the split's lead is owed for.
    pub new_split: Option<Uuid>,
}

/// Who asked for an action, which decides where its answer goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Asker {
    /// A control request, which waits for the reply.
    Control,
    /// The window's own controls, which report a refusal over the row.
    Gui,
}

/// A send whose answer came.
#[derive(Debug)]
pub(crate) struct Finished {
    pub op_id: String,
    pub operation: RemoteOperation,
    pub asker: Asker,
    pub response: Response,
    /// The row the send created, to select once the window shows it unless the selection moved from the baseline.
    pub created: Option<(Uuid, Option<Uuid>)>,
    /// The rows the send brought into the window, whose lead a desktop origin's window takes.
    pub claimed: Vec<Uuid>,
    /// The row whose split the send added.
    pub new_split: Option<Uuid>,
}

/// An operation the window shows on its row: still pending, or with an outcome this machine could not learn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteOperationMark {
    pub op_id: String,
    pub label: &'static str,
    pub target: Option<RemoteOperationTarget>,
    pub unknown: bool,
}

impl From<&RemoteOperationMark> for ControlRemoteOperation {
    fn from(mark: &RemoteOperationMark) -> Self {
        let (session, workspace) = match mark.target {
            Some(RemoteOperationTarget::Session(id)) => (Some(uuid_string(id)), None),
            Some(RemoteOperationTarget::Workspace(id)) => (None, Some(uuid_string(id))),
            None => (None, None),
        };
        Self {
            id: mark.op_id.clone(),
            action: mark.label.to_owned(),
            session,
            workspace,
            state: if mark.unknown { "unknown" } else { "pending" }.to_owned(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum State {
    Sending,
    Awaiting(CatalogPosition),
    Lookup,
    Unknown,
}

#[derive(Debug)]
struct Entry {
    operation: RemoteOperation,
    sent: CatalogPosition,
    order: u64,
    state: State,
}

impl Entry {
    const fn holds_repeat(&self) -> bool {
        matches!(self.state, State::Sending | State::Awaiting(_))
    }

    const fn unknown(&self) -> bool {
        matches!(self.state, State::Lookup | State::Unknown)
    }
}

/// Where the lookups of lost replies stand.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Batch {
    #[default]
    Idle,
    Running,
    /// A snapshot arrived while the batch ran: ask about every lost reply again.
    RunningAgain,
}

struct Outgoing {
    op_id: String,
    answer: Answer,
    asker: Asker,
    select: bool,
    selection: Option<Uuid>,
    /// The rows an undo brings back, read when it was sent: the offer can expire while it is in flight.
    undone: Vec<Uuid>,
    new_split: Option<Uuid>,
}

/// One remote window's actions.
#[derive(Default)]
pub(crate) struct RemoteActions {
    entries: HashMap<String, Entry>,
    sends: Vec<Outgoing>,
    lookup: Option<(String, Answer)>,
    /// The lost replies this batch of lookups already asked about.
    asked: HashSet<String>,
    batch: Batch,
    next_order: u64,
    stopped: bool,
    changed: bool,
    replies: HashMap<String, Response>,
    /// The undoable closes this machine sent whose grace can still run on the server, oldest first, each with when its
    /// reply came (upstream's `undoIDs`).
    undos: Vec<(String, Instant)>,
    /// The plain requests a menu sent, with the label a failure shows under.
    requests: Vec<(&'static str, Answer)>,
    /// The window's shared ssh connections, which each command rides.
    pub(crate) pool: Option<SshConnectionPool>,
    /// The rows each undoable close answered it closed, which its undo brings back.
    undo_rows: HashMap<String, Vec<Uuid>>,
    /// The desktop window every command names; `None` for `ngterm-headless`.
    pub(crate) origin_window: Option<Uuid>,
}

impl std::fmt::Debug for RemoteActions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RemoteActions")
            .field("entries", &self.entries)
            .field("sends", &self.sends.len())
            .finish_non_exhaustive()
    }
}

/// The answer of an action whose reply this machine never got (upstream's string).
pub(crate) fn lost_reply(host: &str, label: &str) -> String {
    format!("{host} did not answer {label}; its outcome is unknown until {host} can be asked")
}

/// The refusal of `command` on a window that is not remote (upstream's `remoteWindowOnly`).
pub(crate) fn remote_window_only(command: &str) -> String {
    format!("{command} acts only on a remote window")
}

/// A plain request's reply from `host`: what it answered, or why there is none (upstream's `request`).
pub(crate) fn server_reply(host: &str, result: &RemoteCommandResult) -> Response {
    if result.status == NOT_SENT {
        return Response::failure(format!("no connection to {host}"));
    }
    serde_json::from_str(result.stdout.trim()).unwrap_or_else(|_| Response::failure(format!("{host} did not answer")))
}

/// The refusal while the window's stream is down.
pub(crate) fn not_connected(host: &str) -> String {
    format!("{host} is not connected")
}

/// How many undoable closes a window remembers (upstream's `undoDepth`).
const UNDO_DEPTH: usize = 20;

impl RemoteActions {
    /// Notes undoable close `undo_id`, answered at `now`, which closed `rows`.
    pub(crate) fn note_undo(&mut self, undo_id: String, rows: Vec<Uuid>, now: Instant) {
        self.undo_rows.insert(undo_id.clone(), rows);
        self.undos.push((undo_id, now));
        let excess = self.undos.len().saturating_sub(UNDO_DEPTH);
        self.undos.drain(..excess);
        self.forget_undo_rows();
    }

    /// Removes and answers the newest undo id whose grace can still run on the server at `now` (upstream's
    /// `takeUndo`).
    pub(crate) fn take_undo(&mut self, now: Instant) -> Option<String> {
        self.undos
            .retain(|(_, at)| now.duration_since(*at) < PENDING_CLOSE_GRACE);
        let taken = self.undos.pop().map(|(id, _)| id);
        let kept: HashSet<&str> = self
            .undos
            .iter()
            .map(|(id, _)| id.as_str())
            .chain(taken.as_deref())
            .collect();
        self.undo_rows.retain(|id, _| kept.contains(id.as_str()));
        taken
    }

    fn forget_undo_rows(&mut self) {
        let kept: HashSet<&str> = self.undos.iter().map(|(id, _)| id.as_str()).collect();
        self.undo_rows.retain(|id, _| kept.contains(id.as_str()));
    }

    /// There is a close an undo at `now` would bring back.
    pub(crate) fn has_undo(&self, now: Instant) -> bool {
        self.undos
            .iter()
            .any(|(_, at)| now.duration_since(*at) < PENDING_CLOSE_GRACE)
    }

    /// Sends `words`, a command that changes no catalog row, with no operation id: repeating it after a lost reply is
    /// harmless (upstream's `request`). `None` when it cannot go out.
    pub(crate) fn request(&self, host: &str, runner: &Arc<dyn RemoteCommandRunner>, words: &[&str]) -> Option<Answer> {
        self.command(host, words, &[] as &[String], false)
            .and_then(|argv| run_pooled_off_thread(self.pool.as_ref(), &[], runner, argv, COMPANION_DEADLINE))
    }

    /// Keeps the answer of a plain request a menu sent, whose failure shows under `label`.
    pub(crate) fn keep_request(&mut self, label: &'static str, answer: Answer) {
        self.requests.push((label, answer));
    }

    /// The plain requests that answered, each with its label and reply.
    pub(crate) fn take_requests(&mut self, host: &str) -> Vec<(&'static str, Response)> {
        let mut done = Vec::new();
        self.requests.retain(|(label, answer)| match take_answer(answer) {
            Some(result) => {
                done.push((*label, server_reply(host, &result)));
                false
            }
            None => true,
        });
        done
    }

    pub(crate) fn with_pool(pool: Option<SshConnectionPool>) -> Self {
        Self {
            pool,
            ..Self::default()
        }
    }

    /// Every operation still pending or unknown, oldest first.
    pub(crate) fn marks(&self) -> Vec<RemoteOperationMark> {
        let mut entries: Vec<(&String, &Entry)> = self.entries.iter().collect();
        entries.sort_by_key(|(_, entry)| entry.order);
        entries
            .into_iter()
            .map(|(op_id, entry)| RemoteOperationMark {
                op_id: op_id.clone(),
                label: entry.operation.label(),
                target: entry.operation.target(),
                unknown: entry.unknown(),
            })
            .collect()
    }

    /// Row `id`'s read-back: `unknown` when one of its operations' outcome was lost, `pending` while one is on its
    /// way, `None` otherwise.
    pub(crate) fn pending_state(&self, id: Uuid) -> Option<&'static str> {
        let target = Some(RemoteOperationTarget::Session(id));
        let mut row = self.entries.values().filter(|entry| entry.operation.target() == target);
        let first = row.next()?;
        if first.unknown() || row.any(Entry::unknown) {
            return Some("unknown");
        }
        Some("pending")
    }

    /// Whether an ssh run is out.
    pub(crate) fn busy(&self) -> bool {
        !self.sends.is_empty() || self.lookup.is_some() || !self.requests.is_empty()
    }

    /// Whether the marks changed since the last call.
    pub(crate) fn take_changed(&mut self) -> bool {
        std::mem::take(&mut self.changed)
    }

    /// The reply of control request `op_id`, once it came.
    pub(crate) fn take_reply(&mut self, op_id: &str) -> Option<Response> {
        self.replies.remove(op_id)
    }

    /// Captures what `operation` is decided on, when it was asked for; refused while the window is not connected.
    pub(crate) fn prepare(
        &self,
        link: Link<'_>,
        operation: RemoteOperation,
        selection: Option<Uuid>,
    ) -> Result<Prepared, String> {
        let host = link.host;
        let catalog = link
            .catalog
            .filter(|_| link.connected && !self.stopped)
            .ok_or_else(|| not_connected(host))?;
        let session = match operation.target() {
            Some(RemoteOperationTarget::Session(id)) if operation.pins_panes() || operation.replaces_scratch() => {
                let session = catalog
                    .workspaces
                    .iter()
                    .flat_map(|workspace| &workspace.sessions)
                    .find(|session| session.id() == id)
                    .ok_or_else(|| format!("no such session on {host}"))?;
                Some(session)
            }
            _ => None,
        };
        let panes = match session.filter(|_| operation.pins_panes()) {
            Some(session) if session.panes.is_empty() => return Err(format!("the session has ended on {host}")),
            Some(session) => Some(session.panes.iter().map(|pane| pane.identity).collect()),
            None => None,
        };
        let scratch = session.filter(|_| operation.replaces_scratch()).map(|session| {
            session
                .fields
                .scratch
                .as_ref()
                .map_or_else(|| "none".to_owned(), |scratch| uuid_string(scratch.pane.identity))
        });
        Ok(Prepared {
            operation,
            sent: CatalogPosition::new(&catalog.epoch, catalog.rev),
            panes,
            scratch,
            selection,
            new_split: None,
        })
    }

    /// Runs `prepared` on the server: its operation id, or the refusal when nothing was sent, the window being down or
    /// the same action on the same row still pending. `select` selects the row it creates once the window shows it.
    pub(crate) fn send(
        &mut self,
        link: Link<'_>,
        runner: &Arc<dyn RemoteCommandRunner>,
        prepared: Prepared,
        asker: Asker,
        select: bool,
    ) -> Result<String, String> {
        let operation = prepared.operation;
        if self.stopped || !link.connected {
            return Err(not_connected(link.host));
        }
        let key = operation.key();
        if self
            .entries
            .values()
            .any(|entry| entry.operation.key() == key && entry.holds_repeat())
        {
            return Err(format!("{} is still pending on {}", operation.label(), link.host));
        }
        let mut words = operation.words();
        if let Some(panes) = &prepared.panes {
            let panes: Vec<String> = panes.iter().copied().map(uuid_string).collect();
            words.extend(["--expect-panes".to_owned(), panes.join(",")]);
        }
        if let Some(scratch) = &prepared.scratch {
            words.extend(["--expect-scratch".to_owned(), scratch.clone()]);
        }
        let op_id = uuid_string(Uuid::new_v4());
        words.extend([
            "--op-id".to_owned(),
            op_id.clone(),
            "--epoch".to_owned(),
            prepared.sent.epoch.clone(),
        ]);
        let undone = match &operation {
            RemoteOperation::UndoClose(undo_id) => self.undo_rows.get(undo_id).cloned().unwrap_or_default(),
            _ => Vec::new(),
        };
        // a far CLI too old for the intent refuses it before it sends anything, so the rerun reuses the operation id
        let answer = self
            .command(link.host, &words, &operation.operands(), operation.attaches_pane())
            .and_then(|line| run_pooled_off_thread(self.pool.as_ref(), &[], runner, line, COMPANION_DEADLINE))
            .ok_or_else(|| format!("no connection to {}", link.host))?;
        self.next_order += 1;
        self.entries.insert(
            op_id.clone(),
            Entry {
                operation,
                sent: prepared.sent,
                order: self.next_order,
                state: State::Sending,
            },
        );
        self.changed = true;
        self.sends.push(Outgoing {
            op_id: op_id.clone(),
            answer,
            asker,
            select,
            selection: prepared.selection,
            undone,
            new_split: prepared.new_split,
        });
        Ok(op_id)
    }

    /// Takes the answers that came: each send settles and is handed back, and each lookup settles its operation.
    pub(crate) fn poll(&mut self, link: Link<'_>, runner: &Arc<dyn RemoteCommandRunner>) -> Vec<Finished> {
        let mut finished = Vec::new();
        let sends = std::mem::take(&mut self.sends);
        for send in sends {
            match take_answer(&send.answer) {
                Some(result) if result.status == NOT_SENT => finished.extend(self.not_sent(link, send)),
                Some(result) => finished.extend(self.answered(link, runner, send, &result)),
                None => self.sends.push(send),
            }
        }
        if let Some((op_id, answer)) = self.lookup.take() {
            match take_answer(&answer) {
                Some(result) => {
                    self.looked_up(link, &op_id, &result.stdout);
                    self.pump(link, runner);
                }
                None => self.lookup = Some((op_id, answer)),
            }
        }
        finished
    }

    fn answered(
        &mut self,
        link: Link<'_>,
        runner: &Arc<dyn RemoteCommandRunner>,
        send: Outgoing,
        result: &RemoteCommandResult,
    ) -> Option<Finished> {
        let operation = self.entries.get(&send.op_id)?.operation.clone();
        if let Some(what) = lacking(&operation, result) {
            return self.too_old(link, send, what);
        }
        let reply: Option<Response> = serde_json::from_str(result.stdout.trim()).ok();
        let typed = reply.as_ref().and_then(typed_result);
        let receipt = typed
            .as_ref()
            .and_then(|result| result.receipt.clone())
            .filter(|receipt| receipt.op_id == send.op_id);
        let claimed = typed
            .as_ref()
            .filter(|_| reply.as_ref().is_some_and(|reply| reply.ok) && receipt.is_some())
            .map(|result| {
                let mut rows = operation.claimed_rows(Some(result));
                rows.extend(send.undone.iter().copied());
                rows
            })
            .unwrap_or_default();
        let closed: Vec<Uuid> = typed
            .as_ref()
            .and_then(|result| result.closed.as_ref())
            .map(|ids| ids.iter().filter_map(|id| Uuid::parse_str(id).ok()).collect())
            .unwrap_or_default();
        let (response, created) = if let (Some(reply), Some(receipt)) = (reply, receipt) {
            self.settle(link, runner, &send.op_id, Some(&receipt));
            let created = typed
                .and_then(|result| result.id)
                .and_then(|id| Uuid::parse_str(&id).ok())
                .filter(|_| send.select && reply.ok)
                .map(|id| (id, send.selection));
            (reply, created)
        } else {
            self.settle(link, runner, &send.op_id, None);
            (Response::failure(lost_reply(link.host, operation.label())), None)
        };
        if response.ok
            && let Some(undo_id) = response
                .result
                .as_ref()
                .filter(|result| result.get("undoable").and_then(Value::as_bool) == Some(true))
                .and_then(|result| result.get("undoID")?.as_str())
        {
            self.note_undo(undo_id.to_owned(), closed, Instant::now());
        }
        let new_split = send.new_split.filter(|_| response.ok);
        if send.asker == Asker::Control {
            self.replies.insert(send.op_id.clone(), response.clone());
        }
        Some(Finished {
            op_id: send.op_id,
            operation,
            asker: send.asker,
            response,
            created,
            claimed,
            new_split,
        })
    }

    /// An operation an older server could not run (a companion move or promotion): nothing ran there, so it leaves no
    /// mark (upstream's `tooOld(_:for:)` with `RemoteOperation.ownCommand`).
    fn too_old(&mut self, link: Link<'_>, send: Outgoing, what: &str) -> Option<Finished> {
        let server = match peer::window_peer(link.host) {
            peer::RemotePeer::Ngterm => "ngterm-headless",
            peer::RemotePeer::Agterm => peer::agterm::SERVER,
        };
        self.unran(send, format!("the {server} on {} is too old for {what}", link.host))
    }

    /// A send whose master never came up: it was never sent, so it leaves no mark (upstream's `notSent`).
    fn not_sent(&mut self, link: Link<'_>, send: Outgoing) -> Option<Finished> {
        self.unran(send, format!("no connection to {}", link.host))
    }

    /// A send that ran nothing on the server: it ends with `message` and leaves no mark.
    fn unran(&mut self, send: Outgoing, message: String) -> Option<Finished> {
        let operation = self.entries.remove(&send.op_id)?.operation;
        self.changed = true;
        let response = Response::failure(message);
        if send.asker == Asker::Control {
            self.replies.insert(send.op_id.clone(), response.clone());
        }
        Some(Finished {
            op_id: send.op_id,
            operation,
            asker: send.asker,
            response,
            created: None,
            claimed: Vec::new(),
            new_split: None,
        })
    }

    fn looked_up(&mut self, link: Link<'_>, op_id: &str, stdout: &str) {
        let receipt = serde_json::from_str::<Response>(stdout.trim())
            .ok()
            .as_ref()
            .and_then(typed_result)
            .and_then(|result| result.receipt)
            .filter(|receipt| receipt.op_id == op_id);
        let looking = self
            .entries
            .get(op_id)
            .is_some_and(|entry| entry.state == State::Lookup);
        if let Some(receipt) = receipt.filter(|_| looking) {
            self.settle_receipt(link, op_id, &receipt);
        }
    }

    /// Drops every mark whose outcome this machine could not learn; answers how many.
    pub(crate) fn dismiss_unknown(&mut self) -> usize {
        let before = self.entries.len();
        self.entries.retain(|_, entry| !entry.unknown());
        let dismissed = before - self.entries.len();
        self.changed |= dismissed > 0;
        dismissed
    }

    /// Ends every lookup: the window is closing.
    pub(crate) fn stop(&mut self) {
        self.stopped = true;
        self.lookup = None;
        self.batch = Batch::Idle;
    }

    /// The catalog moved: settles what its new revision answers. A new snapshot also asks about every lost reply, and
    /// sends a receipt of an epoch the catalog is not in to a lookup.
    pub(crate) fn catalog_moved(&mut self, link: Link<'_>, runner: &Arc<dyn RemoteCommandRunner>, snapshot: bool) {
        let Some(catalog) = link.catalog else {
            return;
        };
        let mut gone = Vec::new();
        for (op_id, entry) in &mut self.entries {
            match &entry.state {
                State::Awaiting(target) if target.epoch == catalog.epoch => {
                    if catalog.rev >= target.rev {
                        gone.push(op_id.clone());
                    }
                }
                State::Awaiting(_) => {
                    if snapshot {
                        entry.state = State::Lookup;
                        self.changed = true;
                    }
                }
                State::Lookup | State::Unknown => {
                    if entry
                        .operation
                        .target()
                        .is_some_and(|target| !contains(catalog, target))
                    {
                        gone.push(op_id.clone());
                    }
                }
                State::Sending => {}
            }
        }
        for op_id in gone {
            self.entries.remove(&op_id);
            self.changed = true;
        }
        if snapshot {
            self.start_lookups(link, runner, true);
        }
    }

    fn settle(
        &mut self,
        link: Link<'_>,
        runner: &Arc<dyn RemoteCommandRunner>,
        op_id: &str,
        receipt: Option<&CatalogReceipt>,
    ) {
        if self.settle_receipt(link, op_id, receipt.unwrap_or(&lost())) {
            self.start_lookups(link, runner, false);
        }
    }

    /// Settles `op_id` by `receipt`; true when its reply turned out lost and a lookup must ask about it.
    fn settle_receipt(&mut self, link: Link<'_>, op_id: &str, receipt: &CatalogReceipt) -> bool {
        let Some(entry) = self.entries.get_mut(op_id) else {
            return false;
        };
        self.changed = true;
        let state = match receipt.outcome.as_str() {
            outcome::NOOP | outcome::REFUSED | outcome::FENCED => None,
            outcome::UNKNOWN => Some(State::Unknown),
            outcome::APPLIED => match (receipt.rev, link.catalog) {
                // a marker answered before its command finished carries no revision: ask again later
                (None, _) => Some(State::Lookup),
                (Some(_), None) => return false,
                (Some(rev), Some(catalog)) => {
                    let target = CatalogPosition::new(&receipt.epoch, rev);
                    if catalog.epoch == target.epoch {
                        (catalog.rev < rev).then_some(State::Awaiting(target))
                    } else if target.epoch == entry.sent.epoch {
                        // the catalog already left the epoch this receipt belongs to, and that epoch never returns
                        Some(State::Lookup)
                    } else {
                        Some(State::Awaiting(target))
                    }
                }
            },
            _ => Some(State::Lookup),
        };
        match state {
            None => {
                self.entries.remove(op_id);
                false
            }
            Some(state) => {
                let lookup = state == State::Lookup;
                entry.state = state;
                lookup
            }
        }
    }

    /// Asks about every lost reply once per batch. A reply lost while a batch runs joins it; a `round` (a new snapshot)
    /// asks about every one again, so a lookup that failed is asked again only then.
    fn start_lookups(&mut self, link: Link<'_>, runner: &Arc<dyn RemoteCommandRunner>, round: bool) {
        if self.stopped || !link.connected || !self.entries.values().any(|entry| entry.state == State::Lookup) {
            return;
        }
        if self.batch != Batch::Idle {
            if round {
                self.batch = Batch::RunningAgain;
            }
            return;
        }
        self.batch = Batch::Running;
        self.asked.clear();
        self.pump(link, runner);
    }

    /// Starts the batch's next lookup, the oldest lost reply it has not asked about.
    fn pump(&mut self, link: Link<'_>, runner: &Arc<dyn RemoteCommandRunner>) {
        while self.batch != Batch::Idle && self.lookup.is_none() {
            if self.stopped || !link.connected {
                self.batch = Batch::Idle;
                return;
            }
            if self.batch == Batch::RunningAgain {
                self.batch = Batch::Running;
                self.asked.clear();
            }
            let next = self
                .entries
                .iter()
                .filter(|(op_id, entry)| entry.state == State::Lookup && !self.asked.contains(*op_id))
                .min_by_key(|(_, entry)| entry.order)
                .map(|(op_id, entry)| (op_id.clone(), entry.sent.clone()));
            let Some((op_id, sent)) = next else {
                self.batch = Batch::Idle;
                return;
            };
            self.asked.insert(op_id.clone());
            let rev = sent.rev.to_string();
            let words = [
                "catalog",
                "op",
                op_id.as_str(),
                "--epoch",
                sent.epoch.as_str(),
                "--rev",
                rev.as_str(),
            ];
            let answer = self
                .command(link.host, &words, &[] as &[String], false)
                .and_then(|argv| run_pooled_off_thread(self.pool.as_ref(), &[], runner, argv, COMPANION_DEADLINE));
            if let Some(answer) = answer {
                self.lookup = Some((op_id, answer));
            }
        }
    }
}

/// What a server that ran nothing is too old for: the operation's own command, or the option of a page row that its CLI
/// refused (upstream's `tooOld(_:for:)`).
fn lacking(operation: &RemoteOperation, result: &RemoteCommandResult) -> Option<&'static str> {
    if let Some((command, what)) = own_command(operation)
        && too_old_for(command, result)
    {
        return Some(what);
    }
    let RemoteOperation::NewPage { companion, page, .. } = operation else {
        return None;
    };
    if !result.refused_arguments() {
        return None;
    }
    match &page.source {
        _ if page.flags.accept_files => Some(ACCEPT_FILES),
        HtmlSource::Markdown { .. } if *companion => Some(MARKDOWN_COMPANION),
        HtmlSource::Markdown { .. } => Some(MARKDOWN_PAGE),
        _ => None,
    }
}

/// The wire command an operation travels as when an older server refuses it whole, with what it does (upstream's
/// `ownCommand`).
const fn own_command(operation: &RemoteOperation) -> Option<(SessionCmd, &'static str)> {
    match operation {
        RemoteOperation::MoveCompanion { .. } => Some((SessionCmd::CompanionMove, "companion moves")),
        RemoteOperation::PromoteCompanion { .. } => Some((SessionCmd::CompanionPromote, "companion promotion")),
        _ => None,
    }
}

/// An older CLI refuses `--parent` or `--top-level`, and a newer CLI's request is refused by an older running server:
/// either way nothing ran there, unlike any other lost reply.
fn too_old_for(command: SessionCmd, result: &RemoteCommandResult) -> bool {
    let command = Command::Session(command);
    result.refused_arguments()
        || serde_json::from_str::<Response>(result.stdout.trim())
            .is_ok_and(|reply| reply.refuses_unknown(command) || refuses_unhandled(&reply, command))
}

/// A server that registers the command but cannot run it yet refuses it by name, before or after its op id.
fn refuses_unhandled(reply: &Response, command: Command) -> bool {
    let name = command.wire_name();
    !reply.ok
        && reply.error.as_deref().is_some_and(|error| {
            error == format!("{name} takes no operation id") || error == format!("{name} is not supported by this host")
        })
}

/// The receipt a lost reply settles by: the lookup is what tells.
fn lost() -> CatalogReceipt {
    CatalogReceipt {
        op_id: String::new(),
        epoch: String::new(),
        outcome: "lost".to_owned(),
        rev: None,
        error: None,
    }
}

fn typed_result(reply: &Response) -> Option<ControlResult> {
    reply
        .result
        .clone()
        .and_then(|result: Value| serde_json::from_value(result).ok())
}

impl RemoteActions {
    /// The ssh line that runs `ngtermctl WORDS -- OPERANDS` on `host`'s `ngterm-headless`, or `agtermctl` on an
    /// agterm-server the host pins; a desktop window's command names that window, so it runs there.
    /// With `attaching`, the line asks the server to hold the program of the pane this machine attaches next.
    fn command<S: AsRef<str>, O: AsRef<str>>(
        &self,
        host: &str,
        words: &[S],
        operands: &[O],
        attaching: bool,
    ) -> Option<OriginLine> {
        let mut words: Vec<&str> = words.iter().map(AsRef::as_ref).collect();
        let window = self.origin_window.map(uuid_string);
        if let Some(window) = &window {
            words.extend(["--window", window.as_str()]);
        }
        OriginLine::new(host, peer::window_peer(host), &words, operands, attaching).ok()
    }
}

fn contains(catalog: &CatalogSnapshot, target: RemoteOperationTarget) -> bool {
    match target {
        RemoteOperationTarget::Session(id) => catalog
            .workspaces
            .iter()
            .any(|workspace| workspace.sessions.iter().any(|session| session.id() == id)),
        RemoteOperationTarget::Workspace(id) => catalog.workspaces.iter().any(|workspace| workspace.id == id),
    }
}

#[cfg(test)]
#[path = "actions_tests.rs"]
mod tests;
