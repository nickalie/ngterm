//! Operation receipts on a served catalog (upstream's `ServerActions+Receipts.swift`): a structural command sent with
//! an `opID` runs at most once, its outcome kept in the operation table and answered to every repeat, and `catalog.op`
//! reads that table, fencing an id it does not hold.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use ngterm_proto::command::{LiveCmd, RecentCmd, SessionCmd, WorkspaceCmd};
use ngterm_proto::{CatalogReceipt, Command, Request, Response};
use serde_json::Value;

use super::operations::{self, CatalogPosition, outcome};
use super::{CatalogKey, Served};
use crate::Core;
use crate::dispatch::Dispatched;
use crate::resolve::Resolver;

/// The refusal of an `opID` sent with `cmd` (upstream's `CatalogOperationBook.operationIDRefusal(for:)`).
pub(crate) fn operation_id_refusal(cmd: Command) -> Option<Response> {
    (!RECEIPT_COMMANDS.contains(&cmd)).then(|| Response::failure(format!("{cmd} takes no operation id")))
}

/// The served structural commands; any other command refuses an `opID`.
const RECEIPT_COMMANDS: [Command; 30] = [
    Command::Session(SessionCmd::New),
    Command::Session(SessionCmd::Split),
    Command::Session(SessionCmd::SplitClose),
    Command::Session(SessionCmd::Swap),
    Command::Session(SessionCmd::Rename),
    Command::Session(SessionCmd::Close),
    Command::Session(SessionCmd::Terminate),
    Command::Session(SessionCmd::Move),
    Command::Session(SessionCmd::CompanionNew),
    Command::Session(SessionCmd::CompanionPage),
    Command::Session(SessionCmd::Page),
    Command::Workspace(WorkspaceCmd::New),
    Command::Workspace(WorkspaceCmd::Rename),
    Command::Workspace(WorkspaceCmd::Delete),
    Command::Workspace(WorkspaceCmd::Move),
    Command::Session(SessionCmd::Scratch),
    Command::Session(SessionCmd::Flag),
    Command::Session(SessionCmd::Tint),
    Command::Workspace(WorkspaceCmd::Flag),
    Command::Workspace(WorkspaceCmd::Tint),
    Command::Session(SessionCmd::Restart),
    Command::Session(SessionCmd::CompanionDuplicate),
    Command::Session(SessionCmd::CompanionConvert),
    Command::Session(SessionCmd::CompanionMove),
    Command::Session(SessionCmd::CompanionPromote),
    Command::Live(LiveCmd::Kill),
    Command::Live(LiveCmd::KillPane),
    Command::Recent(RecentCmd::Open),
    Command::Recent(RecentCmd::Clear),
    Command::Session(SessionCmd::Undo),
];

const PANES_CHANGED: &str = "the session's panes changed; take the catalog again";
const SCRATCH_CHANGED: &str = "the session's scratch changed; take the catalog again";
/// A desktop window's operation once the window is closed or deleted (upstream's `CatalogOperationBook.gone`).
pub(crate) const WINDOW_GONE: &str = "the catalog's window is closed";

fn unsaved(op_id: &str) -> Response {
    Response::failure(format!(
        "the receipt for operation {op_id} could not be saved; ask catalog.op for it"
    ))
}

fn still_running(op_id: &str) -> Response {
    Response::failure(format!(
        "operation {op_id} is still running; ask catalog.op again once it ends"
    ))
}

fn receipt_result(receipt: &CatalogReceipt) -> Value {
    serde_json::json!({ "receipt": receipt })
}

/// A receipt's answer: ok unless the operation was refused, fenced or unknown.
fn reply(receipt: &CatalogReceipt) -> Response {
    let error = match receipt.outcome.as_str() {
        outcome::REFUSED => receipt.error.clone().unwrap_or_default(),
        outcome::FENCED => format!("operation {} was fenced by a lookup and will not run", receipt.op_id),
        outcome::UNKNOWN => format!("operation {} has an unknown outcome and will not run", receipt.op_id),
        _ => return Response::with_result(receipt_result(receipt)),
    };
    Response::failure_with_result(error, receipt_result(receipt))
}

/// `response` with `receipt` in its result.
fn with_receipt(mut response: Response, receipt: &CatalogReceipt) -> Response {
    let value = serde_json::to_value(receipt).unwrap_or(Value::Null);
    match &mut response.result {
        Some(Value::Object(result)) => {
            result.insert("receipt".to_owned(), value);
        }
        _ => response.result = Some(receipt_result(receipt)),
    }
    response
}

/// Where an operation's command is: running, or dropped before it answered (a panic, a step that was never resumed).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Run {
    Active,
    Abandoned,
}

/// The served operations whose commands have not answered yet, shared with each one's [`Running`] guard.
#[derive(Clone, Default)]
pub(crate) struct RunningOperations(Arc<Mutex<BTreeMap<String, Run>>>);

impl RunningOperations {
    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, Run>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn start(&self, op_id: &str, key: CatalogKey, before: i64) -> Running {
        self.lock().insert(op_id.to_owned(), Run::Active);
        Running {
            op_id: op_id.to_owned(),
            key,
            before,
            operations: Arc::clone(&self.0),
        }
    }

    fn state(&self, op_id: &str) -> Option<Run> {
        self.lock().get(op_id).copied()
    }

    fn finish(&self, op_id: &str) {
        self.lock().remove(op_id);
    }

    /// Removes and returns the ids to record as `unknown`: the abandoned ones, and the active ones too when `all`.
    fn take_unsettled(&self, all: bool) -> Vec<String> {
        let mut operations = self.lock();
        let ids: Vec<String> = operations
            .iter()
            .filter(|(_, run)| all || **run == Run::Abandoned)
            .map(|(op_id, _)| op_id.clone())
            .collect();
        for op_id in &ids {
            operations.remove(op_id);
        }
        ids
    }
}

/// Where an operation that runs now leaves the catalog's revisions; dropped before it settles, it marks the operation
/// abandoned, so its id never answers as running again.
struct Running {
    op_id: String,
    key: CatalogKey,
    before: i64,
    operations: Arc<Mutex<BTreeMap<String, Run>>>,
}

impl Drop for Running {
    fn drop(&mut self) {
        let mut operations = self.operations.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(run) = operations.get_mut(&self.op_id) {
            *run = Run::Abandoned;
        }
    }
}

impl Core {
    fn catalog_position(&self, key: CatalogKey) -> Option<CatalogPosition> {
        let served = self.catalog.get(key)?;
        Some(CatalogPosition::new(served.hub.epoch(), served.hub.rev()))
    }

    /// Records `receipt` in `key`'s table and writes it; whether it landed. A failed write keeps it in memory, so this
    /// run still answers the id the same way, but the caller is told nothing durable was kept.
    fn save_receipt(&mut self, key: CatalogKey, receipt: CatalogReceipt) -> bool {
        self.settle_dropped_operations();
        if !self.record_receipt(key, receipt) {
            return false;
        }
        self.save_operations(key)
    }

    /// Records `receipt` in memory only; false without that catalog.
    fn record_receipt(&mut self, key: CatalogKey, receipt: CatalogReceipt) -> bool {
        let Some(position) = self.catalog_position(key) else {
            return false;
        };
        let Some(served) = self.catalog.get_mut(key) else {
            return false;
        };
        served.table.record(receipt, &position);
        true
    }

    /// Writes the open windows, then `key`'s table: upstream saves both in one store write, so an entry never reaches
    /// the disk before the model change it vouches for. A desktop window's table is written only while the window is
    /// open: a reopen writes what it kept. It waits for the disk to take both, since a receipt is a durable answer; the
    /// quit waits once for all. Whether both landed.
    fn save_operations(&mut self, key: CatalogKey) -> bool {
        let windows = self.save_windows();
        let closed = key.is_some_and(|window| !self.library.is_open(window));
        let Some(served) = self.catalog.get_mut(key) else {
            return false;
        };
        if !windows || closed {
            served.windows_unsaved = true;
            served.unsaved = true;
            return false;
        }
        self.save_table_after_windows(key) && (self.library.is_terminating || self.table_landed(key))
    }

    /// Writes `key`'s table alone, after the saves of its windows that the disk still has to take.
    fn save_table_after_windows(&mut self, key: CatalogKey) -> bool {
        let windows = self
            .persistence
            .as_ref()
            .map(|persistence| persistence.full_write_paths(&self.library))
            .unwrap_or_default();
        self.catalog.get_mut(key).is_some_and(|served| served.save(windows))
    }

    /// Waits for the disk to take `key`'s table; whether it did.
    fn table_landed(&mut self, key: CatalogKey) -> bool {
        let landed = self.catalog.get(key).is_some_and(Served::landed);
        if !landed {
            self.mark_late_failures();
        }
        landed
    }

    /// Marks the windows, the index and the tables whose saves failed after the writer had taken them, so the next write
    /// takes them again. Whether the writer had a failure.
    pub(crate) fn mark_late_failures(&mut self) -> bool {
        let failures = crate::persist::writer::take_failures();
        if failures.is_empty() {
            return false;
        }
        let windows = self
            .persistence
            .as_mut()
            .is_some_and(|persistence| persistence.mark_late_failures(&self.library, &failures));
        for key in self.catalog.keys() {
            if let Some(served) = self.catalog.get_mut(key) {
                served.mark_late_failures(&failures, windows);
            }
        }
        true
    }

    /// Writes every open window and the index; whether all were taken. That ends each table's wait for its windows, until
    /// one of them fails late ([`Self::mark_late_failures`]).
    pub(crate) fn save_windows(&mut self) -> bool {
        self.refresh_saved_leads();
        let windows = self
            .persistence
            .as_mut()
            .is_none_or(|persistence| persistence.save_all_checked(&mut self.library));
        if windows {
            for key in self.catalog.keys() {
                let open = key.is_none_or(|window| self.library.is_open(window));
                if let Some(served) = self.catalog.get_mut(key).filter(|_| open) {
                    served.windows_unsaved = false;
                }
            }
        }
        windows
    }

    /// Records `unknown` for each abandoned operation and writes the table: its command may have changed the model, so
    /// no later window write may leave the id to be fenced. Call it before each window write and before a receipt goes
    /// into the table. A table that waits for its windows is written after them; one whose windows landed is written
    /// alone.
    pub(crate) fn settle_dropped_operations(&mut self) {
        self.settle_operations(false);
    }

    /// As [`Core::settle_dropped_operations`], and also records `unknown` for each operation that still runs: on quit
    /// its step never runs again, but its change may already be in the windows.
    pub(crate) fn settle_all_operations(&mut self) {
        self.settle_operations(true);
    }

    fn settle_operations(&mut self, all: bool) {
        self.mark_late_failures();
        for key in self.catalog.keys() {
            self.settle_operations_of(key, all);
        }
    }

    fn settle_operations_of(&mut self, key: CatalogKey, all: bool) {
        let closed = key.is_some_and(|window| !self.library.is_open(window));
        let Some(served) = self.catalog.get_mut(key) else {
            return;
        };
        let dropped = served.running.take_unsettled(all);
        let recorded = !dropped.is_empty();
        let position = CatalogPosition::new(served.hub.epoch(), served.hub.rev());
        for op_id in dropped {
            let unknown = operations::receipt(&op_id, served.hub.epoch(), outcome::UNKNOWN);
            served.table.record(unknown, &position);
        }
        if closed {
            served.unsaved |= recorded;
        } else if served.windows_unsaved {
            self.save_operations(key);
        } else if served.unsaved {
            self.save_table_after_windows(key);
        } else if recorded {
            served.save(Vec::new());
        }
    }

    /// Writes every unsaved table, after its windows when it waits for them; whether no table waits now.
    pub(crate) fn save_waiting_operations(&mut self) -> bool {
        let mut saved = true;
        for key in self.catalog.keys() {
            saved &= self.save_waiting_operations_of(key);
        }
        saved
    }

    /// A closed or deleted window's table waits in memory: it is never written while the window is not open.
    fn save_waiting_operations_of(&mut self, key: CatalogKey) -> bool {
        let closed = key.is_some_and(|window| !self.library.is_open(window));
        let Some(served) = self.catalog.get_mut(key).filter(|_| !closed) else {
            return true;
        };
        if served.windows_unsaved {
            self.save_operations(key)
        } else {
            !served.unsaved || self.save_table_after_windows(key)
        }
    }

    /// Whether the id's command runs now in `key`'s catalog.
    fn operation_running(&self, key: CatalogKey, op_id: &str) -> bool {
        self.catalog
            .get(key)
            .is_some_and(|served| served.running.state(op_id) == Some(Run::Active))
    }

    /// Whether the disk holds what memory does, retrying a write that failed: an entry only memory holds is never
    /// handed out as a receipt, since a restart would lose it. A running id has no entry until its command lands.
    fn operations_durable(&mut self, key: CatalogKey) -> bool {
        self.save_waiting_operations_of(key) && self.table_landed(key)
    }

    /// The refusal of an operation decided on what `request`'s target no longer has: a page row a command cannot
    /// take, other panes, another scratch; on a desktop window, also what reaches outside the window. A target that
    /// resolves to no session is left to the command's own error.
    fn operation_refusal(&self, request: &Request, key: CatalogKey) -> Option<String> {
        if let Some(window) = key
            && let Some(refusal) = self.origin_operation_refusal(request, window)
        {
            return Some(refusal);
        }
        if let Some(refusal) = crate::commands::companion_page::refusal(self, request) {
            return Some(refusal.to_string());
        }
        let args = request.args.as_ref()?;
        let window = key.map(crate::pane_env::uuid_string).or_else(|| args.window.clone());
        let session = Resolver::new(self.library())
            .session(request.target.as_deref(), window.as_deref())
            .ok()
            .and_then(|target| self.library().store(target.window)?.session(target.session))?;
        if let Some(expected) = &args.panes {
            let mut current = Vec::new();
            if session.content() != crate::model::SessionContent::Page {
                current.push(crate::pane_env::uuid_string(session.pane_identity));
            }
            if session.split.exists
                && let Some(split) = session.split_pane_identity
            {
                current.push(crate::pane_env::uuid_string(split));
            }
            let expected: Vec<String> = expected.iter().map(|pane| pane.to_uppercase()).collect();
            if current != expected {
                return Some(PANES_CHANGED.to_owned());
            }
        }
        let scratch = if key.is_some() {
            session
                .live_scratch_identity
                .filter(|identity| self.origin_runs(*identity))
        } else {
            session.scratch_identity
        };
        let current = scratch.map_or_else(|| "none".to_owned(), crate::pane_env::uuid_string);
        let scratch_changed = args
            .scratch
            .as_deref()
            .is_some_and(|expected| !expected.eq_ignore_ascii_case(&current));
        scratch_changed.then(|| SCRATCH_CHANGED.to_owned())
    }

    /// A command sent with `op_id` to `key`'s catalog: answered from the table when the id is there, refused for
    /// another epoch or a changed target, and otherwise run once; while it runs, its id answers as still running.
    pub(crate) fn begin_operation(&mut self, request: &Request, op_id: &str, key: CatalogKey) -> Dispatched {
        if let Some(refusal) = operation_id_refusal(request.cmd) {
            return Dispatched::Done(refusal);
        }
        if !CatalogReceipt::is_valid_op_id(op_id) {
            return Dispatched::Done(Response::failure("invalid operation id"));
        }
        self.settle_dropped_operations();
        if self.operation_running(key, op_id) {
            return Dispatched::Done(still_running(op_id));
        }
        if key.is_some_and(|window| !self.library.is_open(window)) {
            return Dispatched::Done(Response::failure(WINDOW_GONE));
        }
        let Some(served) = self.catalog.get(key) else {
            return Dispatched::Done(Response::failure(crate::dispatch::OPERATION_RECEIPTS_ERROR));
        };
        if let Some(recorded) = served.table.receipt(op_id).cloned() {
            return Dispatched::Done(if self.operations_durable(key) {
                reply(&recorded)
            } else {
                unsaved(op_id)
            });
        }
        let epoch = served.hub.epoch().to_owned();
        let sent = request.args.as_ref().and_then(|args| args.epoch.as_deref());
        let refusal = if sent == Some(epoch.as_str()) {
            self.operation_refusal(request, key)
        } else {
            Some(format!(
                "the catalog is at epoch {epoch}; take its snapshot and send the command again"
            ))
        };
        if let Some(error) = refusal {
            let receipt = CatalogReceipt {
                error: Some(error),
                ..operations::receipt(op_id, &epoch, outcome::REFUSED)
            };
            let saved = self.save_receipt(key, receipt.clone());
            return Dispatched::Done(if saved { reply(&receipt) } else { unsaved(op_id) });
        }
        self.refresh_catalog_of(key);
        let before = self.catalog_position(key).map_or(0, |position| position.rev);
        let operations = self.catalog.get(key).map(|served| served.running.clone());
        let running = operations.unwrap_or_default().start(op_id, key, before);
        let dispatched = match key {
            None => self.begin_plain(request),
            Some(window) => self.run_origin_command(request, window),
        };
        finish_operation(self, running, dispatched)
    }

    /// `catalog.op`: `key`'s receipt of `op_id`, or a fence recorded for it, `unknown` when a drop may have taken its
    /// entry since `sent`.
    pub(crate) fn catalog_operation(
        &mut self,
        op_id: &str,
        sent: Option<&CatalogPosition>,
        key: CatalogKey,
    ) -> Response {
        self.settle_dropped_operations();
        if self.operation_running(key, op_id) {
            return still_running(op_id);
        }
        let Some(served) = self.catalog.get(key) else {
            return Response::failure(crate::dispatch::OPERATION_RECEIPTS_ERROR);
        };
        if let Some(recorded) = served.table.receipt(op_id).cloned() {
            if !self.operations_durable(key) {
                return unsaved(op_id);
            }
            return Response::with_result(receipt_result(&recorded));
        }
        let outcome = if served.table.may_have_dropped(sent) {
            outcome::UNKNOWN
        } else {
            outcome::FENCED
        };
        let fence = operations::receipt(op_id, served.hub.epoch(), outcome);
        if !self.save_receipt(key, fence.clone()) {
            return Response::failure(format!("could not save the fence for operation {op_id}"));
        }
        Response::with_result(receipt_result(&fence))
    }
}

/// Settles a running operation once its command answers: a step still pending carries the operation on.
fn finish_operation(core: &mut Core, running: Running, dispatched: Dispatched) -> Dispatched {
    match dispatched {
        Dispatched::Done(response) => Dispatched::Done(settle_operation(core, &running, response)),
        Dispatched::Pending { after, resume } => Dispatched::Pending {
            after,
            resume: Box::new(move |core: &mut Core| {
                let next = resume(core);
                finish_operation(core, running, next)
            }),
        },
    }
}

/// The receipt of a finished command: refused with its error, applied at the revision its changes reached, or noop.
fn settle_operation(core: &mut Core, running: &Running, response: Response) -> Response {
    if let Some(served) = core.catalog.get(running.key) {
        served.running.finish(&running.op_id);
    }
    core.refresh_catalog_of(running.key);
    let Some(position) = core.catalog_position(running.key) else {
        return unsaved(&running.op_id);
    };
    let receipt = if !response.ok {
        CatalogReceipt {
            error: response.error.clone(),
            ..operations::receipt(&running.op_id, &position.epoch, outcome::REFUSED)
        }
    } else if position.rev > running.before {
        CatalogReceipt {
            rev: Some(position.rev),
            ..operations::receipt(&running.op_id, &position.epoch, outcome::APPLIED)
        }
    } else {
        operations::receipt(&running.op_id, &position.epoch, outcome::NOOP)
    };
    if !core.save_receipt(running.key, receipt.clone()) {
        return unsaved(&running.op_id);
    }
    with_receipt(response, &receipt)
}
