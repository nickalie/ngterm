//! The rows that a shutdown closed before the app (an extension beyond upstream). A shutdown ends the programs, the session
//! server and the app in any order. A program that a signal ended closes its row at once, as each exit does, and the
//! next launch would not have it. Thus the store keeps the row as it was, and for [`SHUTDOWN_LIMIT`] each snapshot of the
//! window has it. If the app still runs after that, the row is gone from the file too.

use std::mem::swap;
use std::time::{Duration, Instant};

use uuid::Uuid;

use super::background::PaneBackgrounds;
use super::pane::StatusPane;
use super::session::Session;
use super::snapshot::session_snapshot;
use super::store::AppStore;
use crate::persist::{PageSlotSnapshot, SessionSnapshot, WorkspaceSnapshot};

/// The longest time between the end of a program and the end of the app that counts as one shutdown.
pub const SHUTDOWN_LIMIT: Duration = Duration::from_secs(5);

/// How the program of a pane ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProgramEnd {
    /// With this exit code.
    Exited(u32),
    /// By a signal that a shutdown sends, with the session server that ran it, or in a way that nobody can tell.
    Stopped,
}

impl ProgramEnd {
    /// Whether a shutdown can have ended the program. An agent handles the signal and exits with 128 and its number. So
    /// does a login shell whose last program a signal ended, when the user leaves it: only the end of a creation
    /// `command` counts by its code. zsh exits with 1 after a hangup, as after an `exit 1` of the user: only its report
    /// (`hung_up`) tells them apart.
    fn can_be_shutdown(self, command: bool, hung_up: bool) -> bool {
        match self {
            Self::Stopped => true,
            Self::Exited(code) => (command && is_shutdown_code(code)) || (code == 1 && hung_up),
        }
    }
}

/// Whether `code` is 128 and the number of a signal that a shutdown sends: SIGHUP, SIGKILL or SIGTERM.
pub(super) fn is_shutdown_code(code: u32) -> bool {
    matches!(code, 129 | 137 | 143)
}

/// A session and its companions as they were before a program ended, each with its place in the workspace.
#[derive(Debug)]
pub(crate) struct RowBefore {
    session: Uuid,
    workspace: Uuid,
    selected: bool,
    /// The panes whose programs a shutdown can have ended, and those that went with them.
    ended: Vec<Uuid>,
    rows: Vec<(usize, SessionSnapshot)>,
}

#[derive(Debug)]
struct KeptRow {
    /// What its timer names.
    record: Uuid,
    before: RowBefore,
    /// The end closed the row. Otherwise it changed the row: a split went, or a parent got a new shell.
    closed: bool,
    /// The panes that the end left in the row.
    left: Vec<Uuid>,
}

/// The kept rows of a window, in the order of their ends.
#[derive(Debug, Default)]
pub(crate) struct ShutdownRows(Vec<KeptRow>);

impl ShutdownRows {
    /// Puts the kept rows into the tree of a snapshot. A row that the user closed or opened again since stays as it is.
    pub(super) fn merge_into(&self, workspaces: &mut [WorkspaceSnapshot]) {
        // the last one closed goes back first: each place is the one before that close
        for kept in self.0.iter().rev() {
            if kept.closed {
                kept.before.reinsert(workspaces);
            } else if let Some(row) = saved_row(workspaces, kept.before.session) {
                kept.undo_end(row);
            }
        }
    }

    /// The session that was selected before the first of them closed.
    pub(super) fn selected(&self) -> Option<Uuid> {
        let first = self.0.iter().find(|kept| kept.closed && kept.before.selected)?;
        Some(first.before.session)
    }

    fn take(&mut self, session: Uuid) -> Option<KeptRow> {
        let index = self.0.iter().position(|kept| kept.before.session == session)?;
        Some(self.0.remove(index))
    }

    /// Drops the row of the timer `record`; whether it was there.
    pub(super) fn expire(&mut self, record: Uuid) -> bool {
        let count = self.0.len();
        self.0.retain(|kept| kept.record != record);
        self.0.len() < count
    }

    pub(crate) fn clear(&mut self) {
        self.0.clear();
    }
}

impl RowBefore {
    fn reinsert(&self, workspaces: &mut [WorkspaceSnapshot]) {
        if saved_row(workspaces, self.session).is_some() {
            return;
        }
        let Some(workspace) = workspaces.iter_mut().find(|workspace| workspace.id == self.workspace) else {
            return;
        };
        for (index, row) in &self.rows {
            if workspace.sessions.iter().all(|session| session.id != row.id) {
                let index = (*index).min(workspace.sessions.len());
                workspace.sessions.insert(index, row.clone());
            }
        }
    }
}

impl KeptRow {
    /// Gives `row` the ended panes and the layout from before the end. The other panes and the rest of the row stay as
    /// they are now. Whether it did: a row that the user split or unsplit since stays as it is.
    fn undo_end(&self, row: &mut SessionSnapshot) -> bool {
        let Some((_, before)) = self.before.rows.iter().find(|(_, before)| before.id == row.id) else {
            return false;
        };
        if saved_panes(row) != self.left {
            return false;
        }
        let mut before = before.clone();
        let has_ended = |pane: Option<Uuid>| pane.is_some_and(|pane| self.before.ended.contains(&pane));
        // the split goes to the left when the left pane ends
        if row.pane_identity == before.split_pane_identity {
            swap_panes(row);
        }
        if has_ended(before.split_pane_identity) {
            copy_split(&before, row);
        }
        row.is_split = before.is_split;
        row.has_split = before.has_split;
        row.split_focused = before.split_focused;
        row.split_axis = before.split_axis;
        row.split_ratio = before.split_ratio;
        row.ended = before.ended;
        if has_ended(before.pane_identity) {
            swap_panes(row);
            swap_panes(&mut before);
            copy_split(&before, row);
            swap_panes(row);
        }
        true
    }
}

/// Takes the panes out of `row` that `ended` does not name.
fn keep_panes(row: &mut SessionSnapshot, ended: &[Uuid]) {
    let is_gone = |pane: Option<Uuid>| pane.is_some_and(|pane| !ended.contains(&pane));
    if is_gone(row.pane_identity) {
        // a split whose shell never told its directory runs in the one of the row
        row.split_cwd.get_or_insert_with(|| row.cwd.clone());
        swap_panes(row);
    }
    if !is_gone(row.split_pane_identity) {
        return;
    }
    copy_split(&SessionSnapshot::default(), row);
    row.is_split = Some(false);
    row.has_split = None;
    row.split_focused = None;
    row.split_axis = None;
    row.split_ratio = None;
    if let Some(pages) = &mut row.pages {
        pages.retain(|page| page.slot == PageSlotSnapshot::Session);
    }
}

/// Exchanges the fields of the two panes of `row`.
fn swap_panes(row: &mut SessionSnapshot) {
    let left_cwd = std::mem::replace(&mut row.cwd, row.split_cwd.take().unwrap_or_default());
    row.split_cwd = Some(left_cwd).filter(|cwd| !cwd.is_empty());
    swap(&mut row.pane_identity, &mut row.split_pane_identity);
    swap(&mut row.shell_profile, &mut row.split_shell_profile);
    swap(&mut row.foreground_command, &mut row.split_foreground_command);
    swap(&mut row.initial_command, &mut row.split_initial_command);
    swap(&mut row.command_wait, &mut row.split_command_wait);
    swap(&mut row.initial_argv, &mut row.split_initial_argv);
    swap(&mut row.restore_command, &mut row.split_restore_command);
    swap(&mut row.agent_ended, &mut row.split_agent_ended);
    if let Some(panes) = &mut row.pane_backgrounds {
        swap(&mut panes.left, &mut panes.right);
    }
}

/// Gives `row` the split pane of `before`.
fn copy_split(before: &SessionSnapshot, row: &mut SessionSnapshot) {
    row.split_pane_identity = before.split_pane_identity;
    row.split_cwd.clone_from(&before.split_cwd);
    row.split_shell_profile.clone_from(&before.split_shell_profile);
    row.split_foreground_command
        .clone_from(&before.split_foreground_command);
    row.split_initial_command.clone_from(&before.split_initial_command);
    row.split_command_wait = before.split_command_wait;
    row.split_initial_argv.clone_from(&before.split_initial_argv);
    row.split_restore_command.clone_from(&before.split_restore_command);
    row.split_agent_ended = before.split_agent_ended;
    let mut panes = row.pane_backgrounds.take().unwrap_or_default();
    panes.right = before.pane_backgrounds.as_ref().and_then(|panes| panes.right.clone());
    row.pane_backgrounds = Some(panes).filter(|panes| *panes != PaneBackgrounds::default());
}

/// The snapshot of `session` without the typed programs that ended too long before `now` for a shutdown.
fn snapshot_at_end(session: &Session, now: Instant) -> SessionSnapshot {
    let mut row = session_snapshot(session);
    if session.sample_ended_before(StatusPane::Left, now) {
        row.foreground_command = None;
    }
    if session.sample_ended_before(StatusPane::Right, now) {
        row.split_foreground_command = None;
    }
    row
}

fn saved_panes(row: &SessionSnapshot) -> Vec<Uuid> {
    row.pane_identity.into_iter().chain(row.split_pane_identity).collect()
}

fn saved_row(workspaces: &mut [WorkspaceSnapshot], id: Uuid) -> Option<&mut SessionSnapshot> {
    workspaces
        .iter_mut()
        .flat_map(|workspace| &mut workspace.sessions)
        .find(|session| session.id == id)
}

impl AppStore {
    /// Session `id` as it is before the program of its pane `pane` ends, for [`AppStore::keep_row`]; `None` if
    /// no snapshot has the session. `runs_command`: the program is the creation
    /// command of the pane, if it has one, and not a login shell. A typed program that ended long before `now` is not in it.
    pub(crate) fn row_before(
        &self,
        id: Uuid,
        pane: Uuid,
        end: ProgramEnd,
        runs_command: bool,
        now: Instant,
    ) -> Option<RowBefore> {
        let at = self.location(id)?;
        let found = self.session(id)?;
        let role = if found.pane_identity == pane {
            StatusPane::Left
        } else {
            StatusPane::Right
        };
        let command = found.pane_launch(role)?.command.is_some() && runs_command;
        let surface = found.pane_slot(role).get();
        let hung_up = surface.is_some_and(|surface| surface.command_line().hung_up);
        if !found.is_persistable() {
            return None;
        }
        let workspace = &self.workspaces[at.workspace];
        let rows = workspace
            .sessions
            .iter()
            .enumerate()
            .filter(|(_, session)| session.id() == id || session.parent_id() == Some(id))
            .filter(|(_, session)| session.is_persistable())
            .map(|(index, session)| (index, snapshot_at_end(session, now)))
            .collect();
        Some(RowBefore {
            session: id,
            workspace: workspace.id(),
            selected: self.selected_session_id == Some(id),
            ended: Vec::from_iter(end.can_be_shutdown(command, hung_up).then_some(pane)),
            rows,
        })
    }

    /// Keeps `before` in the snapshots until the timer that this asks for fires
    /// ([`AppStore::finalize_pending_close`]). After a second end in the same session, `before` also has the panes of the
    /// first one. An end that no shutdown can have caused keeps nothing itself, but when it closes the row, the panes that a
    /// shutdown ended before it stay: also the pane itself, if this was the end of the new shell of a parent.
    pub(crate) fn keep_row(&mut self, mut before: RowBefore) {
        let record = Uuid::new_v4();
        let now = self.session(before.session).map(session_snapshot);
        if before.ended.is_empty() && now.is_some() {
            return;
        }
        let mut row = before.rows.iter_mut().find(|(_, row)| row.id == before.session);
        let left = now.as_ref().map(saved_panes).unwrap_or_default();
        if now.is_some()
            && let Some((_, row)) = &row
        {
            // the new shell of a parent also takes the place of a hidden split that never started
            let gone = saved_panes(row).into_iter().filter(|pane| !left.contains(pane));
            before.ended.extend(gone);
        }
        if let Some(kept) = self.shutdown_rows.take(before.session)
            && !kept.closed
            && let Some((_, row)) = &mut row
            && kept.undo_end(row)
        {
            before.ended.extend(kept.before.ended);
            keep_panes(row, &before.ended);
        }
        if before.ended.is_empty() {
            return;
        }
        self.shutdown_rows.0.push(KeptRow {
            record,
            before,
            closed: now.is_none(),
            left,
        });
        self.outbox.pending_closes.push((record, SHUTDOWN_LIMIT));
        self.save();
    }

    /// The app ends within the limit: the kept rows stay in the file, so they leave Open Recent.
    pub(crate) fn forget_recent_of_kept_rows(&mut self) {
        let kept: Vec<Uuid> = self
            .shutdown_rows
            .0
            .iter()
            .filter(|kept| kept.closed && self.session(kept.before.session).is_none())
            .map(|kept| kept.before.session)
            .collect();
        for item in self.recent_closed_items() {
            if item.session.is_some_and(|recent| kept.contains(&recent.snapshot.id)) {
                self.remove_recent_closed_item(item.id);
            }
        }
    }
}
