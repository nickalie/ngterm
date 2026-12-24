//! The rows that a shutdown closed before the app (an extension beyond upstream). A shutdown ends the programs, the session
//! server and the app in any order. A program that a signal ended closes its row at once, as each exit does, and the
//! next launch would not have it. Thus the store keeps the row as it was, and for [`SHUTDOWN_LIMIT`] each snapshot of the
//! window has it. If the app still runs after that, the row is gone from the file too.

use std::time::Duration;

use uuid::Uuid;

use super::background::{BackgroundWatermark, PaneBackgrounds};
use super::pane::StatusPane;
use super::snapshot::session_snapshot;
use super::store::AppStore;
use crate::persist::{SessionSnapshot, WorkspaceSnapshot};
use crate::shell_profiles::ShellProfile;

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
    /// The panes whose programs ended.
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
        let running: Vec<SavedPane> = [StatusPane::Left, StatusPane::Right]
            .map(|role| SavedPane::of(row, role))
            .into_iter()
            .filter(|pane| {
                pane.identity
                    .is_some_and(|identity| !self.before.ended.contains(&identity))
            })
            .collect();
        for role in [StatusPane::Left, StatusPane::Right] {
            let pane = SavedPane::of(before, role);
            let now = running.iter().find(|now| now.identity == pane.identity).cloned();
            now.unwrap_or(pane).put(row, role);
        }
        row.is_split = before.is_split;
        row.has_split = before.has_split;
        row.split_focused = before.split_focused;
        row.split_axis = before.split_axis;
        row.split_ratio = before.split_ratio;
        row.ended = before.ended;
        true
    }
}

/// The fields of a saved session that belong to one of its panes.
#[derive(Debug, Clone)]
struct SavedPane {
    identity: Option<Uuid>,
    cwd: Option<String>,
    shell_profile: Option<ShellProfile>,
    foreground: Option<Vec<String>>,
    command: Option<String>,
    wait: Option<bool>,
    argv: Option<Vec<String>>,
    pin: Option<String>,
    agent_ended: Option<bool>,
    background: Option<BackgroundWatermark>,
}

impl SavedPane {
    fn of(row: &SessionSnapshot, role: StatusPane) -> Self {
        let row = row.clone();
        let backgrounds = row.pane_backgrounds.unwrap_or_default();
        if role == StatusPane::Right {
            return Self {
                identity: row.split_pane_identity,
                cwd: row.split_cwd,
                shell_profile: row.split_shell_profile,
                foreground: row.split_foreground_command,
                command: row.split_initial_command,
                wait: row.split_command_wait,
                argv: row.split_initial_argv,
                pin: row.split_restore_command,
                agent_ended: row.split_agent_ended,
                background: backgrounds.right,
            };
        }
        Self {
            identity: row.pane_identity,
            cwd: Some(row.cwd),
            shell_profile: row.shell_profile,
            foreground: row.foreground_command,
            command: row.initial_command,
            wait: row.command_wait,
            argv: row.initial_argv,
            pin: row.restore_command,
            agent_ended: row.agent_ended,
            background: backgrounds.left,
        }
    }

    fn put(self, row: &mut SessionSnapshot, role: StatusPane) {
        let mut backgrounds = row.pane_backgrounds.take().unwrap_or_default();
        if role == StatusPane::Right {
            row.split_pane_identity = self.identity;
            row.split_cwd = self.cwd;
            row.split_shell_profile = self.shell_profile;
            row.split_foreground_command = self.foreground;
            row.split_initial_command = self.command;
            row.split_command_wait = self.wait;
            row.split_initial_argv = self.argv;
            row.split_restore_command = self.pin;
            row.split_agent_ended = self.agent_ended;
            backgrounds.right = self.background;
        } else {
            row.pane_identity = self.identity;
            row.cwd = self.cwd.unwrap_or_else(|| std::mem::take(&mut row.cwd));
            row.shell_profile = self.shell_profile;
            row.foreground_command = self.foreground;
            row.initial_command = self.command;
            row.command_wait = self.wait;
            row.initial_argv = self.argv;
            row.restore_command = self.pin;
            row.agent_ended = self.agent_ended;
            backgrounds.left = self.background;
        }
        row.pane_backgrounds = Some(backgrounds).filter(|panes| *panes != PaneBackgrounds::default());
    }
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
    /// Session `id` as it is before the program of its pane `token` ends, for [`AppStore::keep_row`]; `None` for the
    /// scratch, if no shutdown can have caused that end, or if no snapshot has the session. `in_shell`: the pane started
    /// in a login shell instead of with its creation command.
    pub(crate) fn row_before(&self, id: Uuid, token: &str, end: ProgramEnd, in_shell: bool) -> Option<RowBefore> {
        let at = self.location(id)?;
        let found = self.session(id)?;
        let role = found.pane_role_for_token(token)?;
        let command = found.pane_launch(role)?.command.is_some() && !in_shell;
        if !end.can_be_shutdown(command) || !found.is_persistable() {
            return None;
        }
        let ended = match role {
            StatusPane::Right => found.split_pane_identity,
            _ => Some(found.pane_identity),
        };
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
            ended: ended.into_iter().collect(),
            rows,
        })
    }

    /// Keeps `before` in the snapshots until the timer that this asks for fires
    /// ([`AppStore::finalize_pending_close`]). After a second end in the same session, `before` also has the panes of the first one.
    pub(crate) fn keep_row(&mut self, mut before: RowBefore) {
        let record = Uuid::new_v4();
        let now = self.session(before.session).map(session_snapshot);
        let row = before.rows.iter_mut().find(|(_, row)| row.id == before.session);
        if let Some(kept) = self.shutdown_rows.take(before.session)
            && !kept.closed
            && let Some((_, row)) = row
            && kept.undo_end(row)
        {
            before.ended.extend(kept.before.ended);
        }
        self.shutdown_rows.0.push(KeptRow {
            record,
            before,
            closed: now.is_none(),
            left: now.as_ref().map(saved_panes).unwrap_or_default(),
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
