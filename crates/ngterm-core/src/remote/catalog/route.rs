//! A remote window's actions on the core (upstream's `ControlServer+RemoteActions.swift` and
//! `AppActions+RemoteCatalog.swift`): a control request or a gesture that makes, changes or ends a row goes to the
//! window's server, its mark shows on the row until the catalog settles it, and its reply goes back to the asker.

use std::collections::VecDeque;
use std::time::Duration;

use ngterm_proto::tree::ControlTree;
use ngterm_proto::{ControlRemoteOperation, ControlResult, Response};
use uuid::Uuid;

use super::actions::{Asker, Finished, Prepared, lost_reply};
use super::operation::{RemoteOperation, RemoteOperationTarget};
use super::run::{CatalogRun, PendingSelection};
use crate::Core;
use crate::dispatch::Dispatched;
use crate::error::ControlError;
use crate::model::AppStore;
use crate::pane_env::uuid_string;
use crate::remote::frames;
use crate::remote::peer::RemotePeer;
use crate::remote::ssh;
use crate::remote::tree::tree_deadline;
use crate::remote::viewer::{Answer, run_off_thread, take_answer};

/// How often a control request whose action is out looks for its reply.
const REPLY_POLL: Duration = Duration::from_millis(20);

impl Core {
    /// Sends `operation` to remote window `window`'s server for the window's own controls; false for a local window,
    /// whose change is the caller's. A refusal shows over the row it names, else over the selected one. `select`
    /// selects the row it creates once the window shows it.
    pub(crate) fn perform_remote(&mut self, window: Uuid, operation: RemoteOperation, select: bool) -> bool {
        if !self.library.is_remote_window(window) {
            return false;
        }
        let label = operation.label();
        let target = operation.target();
        if let Err(error) = self.send_remote(window, operation, Asker::Gui, select) {
            self.report_remote_refusal(window, label, target, &error);
        }
        true
    }

    /// Sends `operations` of the window's own controls to remote window `window`'s server one after another, each after
    /// the previous reply, for a batch whose order matters (upstream's `performRemoteInOrder`). A refusal shows over
    /// the row it names and stops the rest. False for no operation or a local window.
    pub(super) fn perform_remote_in_order(&mut self, window: Uuid, operations: Vec<RemoteOperation>) -> bool {
        if operations.is_empty() || !self.library.is_remote_window(window) {
            return false;
        }
        let mut prepared = VecDeque::with_capacity(operations.len());
        for operation in operations {
            let (label, target) = (operation.label(), operation.target());
            match self.prepare_remote(window, operation) {
                Ok(step) => prepared.push_back(step),
                Err(error) => {
                    self.report_remote_refusal(window, label, target, &error);
                    return true;
                }
            }
        }
        self.send_next_in_order(window, prepared);
        true
    }

    fn send_next_in_order(&mut self, window: Uuid, mut rest: VecDeque<Prepared>) {
        let Some(step) = rest.pop_front() else {
            return;
        };
        let (label, target) = (step.operation.label(), step.operation.target());
        match self.send_prepared(window, step, Asker::Gui, false) {
            Ok(op_id) => {
                if let Some(run) = self
                    .remote
                    .viewer
                    .catalogs
                    .get_mut(&window)
                    .filter(|_| !rest.is_empty())
                {
                    run.ordered.push((op_id, rest));
                }
            }
            Err(error) => self.report_remote_refusal(window, label, target, &error),
        }
    }

    /// Sends what waited for `done`'s reply, or drops it when the server refused `done`.
    fn continue_in_order(&mut self, window: Uuid, done: &Finished) {
        let Some(run) = self.remote.viewer.catalogs.get_mut(&window) else {
            return;
        };
        let Some(at) = run.ordered.iter().position(|(op_id, _)| *op_id == done.op_id) else {
            return;
        };
        let (_, rest) = run.ordered.swap_remove(at);
        if done.response.ok {
            self.send_next_in_order(window, rest);
        }
    }

    /// Sends `operation` for a control request and answers with the server's reply once it comes.
    pub(crate) fn begin_remote_operation(
        &mut self,
        window: Uuid,
        operation: RemoteOperation,
        select: bool,
    ) -> Dispatched {
        let host = self.remote_host(window);
        let lost = lost_reply(&host, operation.label());
        // a page the server makes keeps its outcome there, which `session.overlay.result --page` reads
        let page_host = matches!(operation, RemoteOperation::NewPage { .. }).then_some(host);
        match self.send_remote(window, operation, Asker::Control, select) {
            Ok(op_id) => {
                let client = self.remote.viewer.catalogs.get(&window).map(CatalogRun::client);
                let awaited = Awaited {
                    window,
                    client,
                    op_id,
                    lost,
                    page_host,
                };
                await_reply(awaited)
            }
            Err(error) => Dispatched::done(Err(ControlError::rejected(error))),
        }
    }

    fn send_remote(
        &mut self,
        window: Uuid,
        operation: RemoteOperation,
        asker: Asker,
        select: bool,
    ) -> Result<String, String> {
        let prepared = self.prepare_remote(window, operation)?;
        self.send_prepared(window, prepared, asker, select)
    }

    fn prepare_remote(&self, window: Uuid, operation: RemoteOperation) -> Result<Prepared, String> {
        let store = self.library.store(window);
        let selection = store.and_then(AppStore::selected_session_id);
        // read before the send: the catalog may bring the split before the reply
        let new_split = match &operation {
            RemoteOperation::SetSplit {
                session, shown: true, ..
            } => store
                .and_then(|store| store.session(*session))
                .filter(|row| !row.split.exists)
                .map(|_| *session),
            _ => None,
        };
        let Some(run) = self.remote.viewer.catalogs.get(&window) else {
            return Err(super::actions::not_connected(&self.remote_host(window)));
        };
        let link = super::actions::link(&run.stream);
        let mut prepared = run.actions.prepare(link, operation, selection)?;
        prepared.new_split = new_split;
        Ok(prepared)
    }

    fn send_prepared(
        &mut self,
        window: Uuid,
        prepared: Prepared,
        asker: Asker,
        select: bool,
    ) -> Result<String, String> {
        let held_scratch = match prepared.operation {
            RemoteOperation::SetScratch { session, .. } if prepared.operation.attaches_pane() => Some(session),
            _ => None,
        };
        let host = self.remote_host(window);
        let Some(run) = self.remote.viewer.catalogs.get_mut(&window) else {
            return Err(super::actions::not_connected(&host));
        };
        let link = super::actions::link(&run.stream);
        let sent = run.actions.send(link, &self.remote.runner, prepared, asker, select);
        // a desktop server runs its scratch on its own screen and ignores the hold
        if let Some(row) = held_scratch.filter(|_| sent.is_ok() && !run.stream.desktop_origin()) {
            run.claims.hold_scratch(row);
        }
        self.remote_actions_changed(window);
        sent
    }

    pub(super) fn remote_host(&self, window: Uuid) -> String {
        self.library
            .remote_source(window)
            .map(|source| source.host.clone())
            .unwrap_or_default()
    }

    /// Reads page `page`'s outcome on `host`, which holds it (upstream's `serverPageResult`): the page a remote window
    /// made there is only viewed here.
    pub(crate) fn begin_server_page_result(&self, host: &str, page: Uuid) -> Dispatched {
        let id = uuid_string(page);
        let unanswered = format!("{host} did not answer for page {id}");
        let Ok(argv) = ssh::control_command(
            host,
            RemotePeer::Ngterm,
            &["session", "overlay", "result", "--page", &id],
        ) else {
            return Dispatched::done(Err(ControlError::rejected(format!("{host} cannot be addressed"))));
        };
        match run_off_thread(&self.remote.runner, argv, tree_deadline(host)) {
            Some(answer) => await_page_result(answer, unanswered),
            None => Dispatched::Done(Response::failure(unanswered)),
        }
    }

    /// Takes the answers of window `window`'s actions that came.
    pub(crate) fn poll_remote_actions(&mut self, window: Uuid) {
        let Some(run) = self.remote.viewer.catalogs.get_mut(&window) else {
            return;
        };
        let link = super::actions::link(&run.stream);
        let finished = run.actions.poll(link, &self.remote.runner);
        for done in finished {
            self.remote_action_finished(window, &done);
        }
        self.poll_server_requests(window);
        self.remote_actions_changed(window);
    }

    /// Window `window`'s catalog moved; `snapshot` for a whole one.
    pub(crate) fn remote_catalog_moved(&mut self, window: Uuid, snapshot: bool) {
        let Some(run) = self.remote.viewer.catalogs.get_mut(&window) else {
            return;
        };
        let link = super::actions::link(&run.stream);
        run.actions.catalog_moved(link, &self.remote.runner, snapshot);
        self.remote_actions_changed(window);
    }

    fn remote_action_finished(&mut self, window: Uuid, done: &Finished) {
        if let Some((created, baseline)) = done.created {
            let visit = done.asker == Asker::Gui;
            self.select_when_shown(
                window,
                PendingSelection {
                    created,
                    baseline,
                    visit,
                },
            );
        }
        let made = done
            .response
            .result
            .as_ref()
            .and_then(|result| result.get("id")?.as_str())
            .and_then(frames::parse_uuid)
            .filter(|_| done.response.ok);
        if let (RemoteOperation::NewWorkspace { collapsed: true, .. }, Some(made)) = (&done.operation, made) {
            self.collapse_when_shown(window, made);
        }
        if !done.claimed.is_empty() || done.new_split.is_some() {
            self.claim_catalog_rows(window, &done.claimed, done.new_split, done.operation.attaches_pane());
        }
        if !done.response.ok
            && let RemoteOperation::SetScratch { session, .. } = done.operation
            && let Some(run) = self.remote.viewer.catalogs.get_mut(&window)
        {
            run.claims.scratch_claimed(session);
        }
        if done.asker == Asker::Gui && !done.response.ok {
            let error = done
                .response
                .error
                .clone()
                .unwrap_or_else(|| format!("{} was not done", done.operation.label()));
            self.report_remote_refusal(window, done.operation.label(), done.operation.target(), &error);
        }
        self.continue_in_order(window, done);
        tracing::debug!(%window, op_id = %done.op_id, ok = done.response.ok, "a remote window's action answered");
    }

    /// Selects the row `pending` names once the catalog brings it, unless the selection moved (upstream's
    /// `selectWhenShown`).
    fn select_when_shown(&mut self, window: Uuid, pending: PendingSelection) {
        let Some(store) = self.library.store_mut(window) else {
            return;
        };
        if store.selected_session_id() != pending.baseline {
            return;
        }
        if store.session(pending.created).is_some() {
            pending.select(store);
            return;
        }
        if let Some(run) = self.remote.viewer.catalogs.get_mut(&window) {
            run.pending_selection = Some(pending);
        }
    }

    /// Folds workspace `id`, made for window `window` with `--collapsed`, whether its row is shown already or arrives
    /// later (upstream's `collapseWhenShown`): folds are each machine's own.
    fn collapse_when_shown(&mut self, window: Uuid, id: Uuid) {
        let Some(store) = self.library.store_mut(window) else {
            return;
        };
        if store.workspace(id).is_some() {
            store.set_workspace_expanded(id, false);
        } else if let Some(run) = self.remote.viewer.catalogs.get_mut(&window) {
            run.pending_collapse.insert(id);
        }
    }

    /// Shows why the server did not take an action, over the row it named or the selected one.
    fn report_remote_refusal(&mut self, window: Uuid, label: &str, target: Option<RemoteOperationTarget>, error: &str) {
        let store = self.library.store(window);
        let named = match target {
            Some(RemoteOperationTarget::Session(id)) => store.and_then(|store| store.session(id)).map(|_| id),
            _ => None,
        };
        let row = named.or_else(|| store.and_then(AppStore::selected_session_id));
        self.action_failed(label, window, row, error);
    }

    fn remote_actions_changed(&mut self, window: Uuid) {
        let changed = self
            .remote
            .viewer
            .catalogs
            .get_mut(&window)
            .is_some_and(|run| run.actions.take_changed());
        if changed && let Some(store) = self.library.store_mut(window) {
            store.schedule_tree_changed();
        }
    }

    /// The `remote` node's operations of window `window`: still pending or with an unknown outcome; `None` when there
    /// are none.
    pub(crate) fn remote_operations(&self, window: Uuid) -> Option<Vec<ControlRemoteOperation>> {
        let marks = self.remote.viewer.catalogs.get(&window)?.actions.marks();
        (!marks.is_empty()).then(|| marks.iter().map(ControlRemoteOperation::from).collect())
    }

    /// Each row of remote window `window`'s tree reads back its operations' state (`tree.session.pending`).
    pub(crate) fn project_remote_pending(&self, window: Option<Uuid>, tree: &mut ControlTree) {
        let Some(run) = window.and_then(|window| self.remote.viewer.catalogs.get(&window)) else {
            return;
        };
        for node in tree
            .workspaces
            .iter_mut()
            .flat_map(|workspace| workspace.sessions.iter_mut())
        {
            node.pending = frames::parse_uuid(&node.id)
                .and_then(|id| run.actions.pending_state(id))
                .map(str::to_owned);
        }
    }

    /// How many actions of remote window `window` have an outcome it could not learn (upstream's `unknownCount`).
    #[must_use]
    pub fn remote_unknown_count(&self, window: Uuid) -> usize {
        self.remote
            .viewer
            .catalogs
            .get(&window)
            .map_or(0, |run| run.actions.marks().iter().filter(|mark| mark.unknown).count())
    }

    /// The connection strip's Dismiss: forgets remote window `window`'s actions with an unknown outcome. Commit
    /// afterwards.
    pub fn dismiss_remote_unknown_outcomes(&mut self, window: Uuid) {
        // a local or closed window has nothing to dismiss
        let _ = self.dismiss_remote_unknown(window);
    }

    /// `window.remote.dismiss`: drops remote window `window`'s marks whose outcome this machine could not learn.
    pub(crate) fn dismiss_remote_unknown(&mut self, window: Uuid) -> Result<ControlResult, ControlError> {
        let Some(run) = self
            .remote
            .viewer
            .catalogs
            .get_mut(&window)
            .filter(|_| self.library.is_remote_window(window))
        else {
            return Err(ControlError::rejected(super::actions::remote_window_only(
                "window.remote.dismiss",
            )));
        };
        let dismissed = run.actions.dismiss_unknown();
        self.remote_actions_changed(window);
        Ok(ControlResult::text(format!("{dismissed} dismissed")))
    }
}

fn await_page_result(answer: Answer, unanswered: String) -> Dispatched {
    Dispatched::Pending {
        after: REPLY_POLL,
        resume: Box::new(move |_core: &mut Core| match take_answer(&answer) {
            None => await_page_result(answer, unanswered),
            Some(result) => Dispatched::Done(
                serde_json::from_str::<Response>(result.stdout.trim())
                    .unwrap_or_else(|_| Response::failure(unanswered)),
            ),
        }),
    }
}

/// A control request's operation waiting for its reply.
struct Awaited {
    window: Uuid,
    /// The run the operation went out on.
    client: Option<u64>,
    op_id: String,
    /// The answer once that run ended first (the window closed, or closed and opened again) and the reply can no
    /// longer come.
    lost: String,
    /// The server of a page row the operation makes.
    page_host: Option<String>,
}

/// Waits for the reply of `awaited`'s operation; a page row the server made is remembered with its server.
fn await_reply(awaited: Awaited) -> Dispatched {
    Dispatched::Pending {
        after: REPLY_POLL,
        resume: Box::new(move |core: &mut Core| {
            let window = awaited.window;
            core.poll_remote_actions(window);
            let Some(run) = core
                .remote
                .viewer
                .catalogs
                .get_mut(&window)
                .filter(|run| Some(run.client()) == awaited.client)
            else {
                return Dispatched::Done(Response::failure(awaited.lost));
            };
            let Some(reply) = run.actions.take_reply(&awaited.op_id) else {
                return await_reply(awaited);
            };
            let page = reply
                .result
                .as_ref()
                .filter(|_| reply.ok)
                .and_then(|result| result.get("pageID"))
                .and_then(serde_json::Value::as_str)
                .and_then(frames::parse_uuid);
            if let (Some(page), Some(host)) = (page, awaited.page_host) {
                core.remote.viewer.forwarded_pages.insert(page, host);
            }
            Dispatched::Done(reply)
        }),
    }
}
