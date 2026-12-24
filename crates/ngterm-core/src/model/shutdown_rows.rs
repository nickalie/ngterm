//! The rows that a shutdown closed before the app (an extension beyond upstream). A shutdown ends the programs, the session
//! server and the app in any order. A program that a signal ended closes its row at once, as each exit does, and the
//! next launch would not have it. Thus the store keeps the row as it was, and for [`SHUTDOWN_LIMIT`] each snapshot of the
//! window has it. If the app still runs after that, the row is gone from the file too.

use std::time::Duration;

use uuid::Uuid;

use super::snapshot::session_snapshot;
use super::store::AppStore;
use crate::persist::{SessionSnapshot, WorkspaceSnapshot};

/// The longest time between the end of a program and the end of the app that counts as one shutdown.
pub const SHUTDOWN_LIMIT: Duration = Duration::from_secs(5);

/// How the program of a pane ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProgramEnd {
    /// With this exit code.
    Exited(u32),
    /// By a signal that a shutdown sends, or with the session server that ran it.
    Stopped,
}

impl ProgramEnd {
    /// Whether a shutdown can have ended the program. An agent handles the signal and exits with 128 and its number. So
    /// does a login shell whose last program a signal ended, when the user leaves it: only the end of a creation
    /// `command` counts by its code.
    fn can_be_shutdown(self, command: bool) -> bool {
        match self {
            Self::Stopped => true,
            Self::Exited(code) => command && matches!(code, 129 | 137 | 143),
        }
    }
}

/// A session and its companions as they were before a program ended, each with its place in the workspace.
#[derive(Debug)]
pub(crate) struct RowBefore {
    session: Uuid,
    workspace: Uuid,
    selected: bool,
    rows: Vec<(usize, SessionSnapshot)>,
}

#[derive(Debug)]
struct KeptRow {
    /// What its timer names.
    record: Uuid,
    before: RowBefore,
    /// The end closed the row. Otherwise it changed the row: a split went, or a parent got a new shell.
    closed: bool,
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
            } else {
                kept.before.replace(workspaces);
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

    fn replace(&self, workspaces: &mut [WorkspaceSnapshot]) {
        let before = self.rows.iter().find(|(_, row)| row.id == self.session);
        if let Some((_, before)) = before
            && let Some(row) = saved_row(workspaces, self.session)
        {
            let leads = std::mem::take(&mut row.leads);
            *row = SessionSnapshot {
                leads,
                ..before.clone()
            };
        }
    }
}

fn saved_row(workspaces: &mut [WorkspaceSnapshot], id: Uuid) -> Option<&mut SessionSnapshot> {
    workspaces
        .iter_mut()
        .flat_map(|workspace| &mut workspace.sessions)
        .find(|session| session.id == id)
}

impl AppStore {
    /// Session `id` as it is before the end of a program that ran as its creation `command` or not, for
    /// [`AppStore::keep_row`]; `None` if no shutdown can have caused that end, or if no snapshot has the session.
    pub(crate) fn row_before(&self, id: Uuid, end: ProgramEnd, command: bool) -> Option<RowBefore> {
        let at = self.location(id)?;
        if !end.can_be_shutdown(command) || !self.session(id)?.is_persistable() {
            return None;
        }
        let workspace = &self.workspaces[at.workspace];
        let rows = workspace
            .sessions
            .iter()
            .enumerate()
            .filter(|(_, session)| session.id() == id || session.parent_id() == Some(id))
            .filter(|(_, session)| session.is_persistable())
            .map(|(index, session)| (index, session_snapshot(session)))
            .collect();
        Some(RowBefore {
            session: id,
            workspace: workspace.id(),
            selected: self.selected_session_id == Some(id),
            rows,
        })
    }

    /// Keeps `before` in the snapshots until the timer that this asks for fires
    /// ([`AppStore::finalize_pending_close`]). A second end in the same session keeps the row from before the first one.
    pub(crate) fn keep_row(&mut self, before: RowBefore) {
        let record = Uuid::new_v4();
        let closed = self.session(before.session).is_none();
        let before = match self.shutdown_rows.take(before.session) {
            Some(kept) if !kept.closed => RowBefore {
                selected: before.selected,
                ..kept.before
            },
            _ => before,
        };
        self.shutdown_rows.0.push(KeptRow { record, before, closed });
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
