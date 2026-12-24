//! The model ↔ snapshot boundary (upstream's `AppStore+Snapshot.swift` and `AppStore.restore(from:launchRestore:)`):
//! building a [`Snapshot`] from a window's live tree, and rebuilding the tree from one. A restored tree
//! regroups each workspace's companions under their parents, so a hand-edited order or a dangling link cannot split a
//! group.
//!
//! `launch_restore` marks an app-bootstrap restore, the only path that arms anything executable: the captured
//! foreground commands and the sticky `session.restore` override go to each pane's transient pending slots, which a
//! snapshot never serializes. Every other rebuild (reopening a closed window mid-run) arms nothing executable; its saved
//! leads are armed as at launch.

use std::collections::{BTreeMap, HashMap, HashSet};

use uuid::Uuid;

use super::background::PaneBackgrounds;
use super::companions::SessionContent;
use super::companions::regrouped_companions;
use super::page_snapshot::{restore_pages, restore_row_page, session_pages};
use super::pane::{SplitAxis, StatusPane, clamp_split_ratio};
use super::recency::{RECENCY_LIMIT, RecencyStack};
use super::session::{Session, SessionSeed};
use super::store::{AppStore, SIDEBAR_WIDTH_DEFAULT, clamp_sidebar_width};
use super::workspace::{SidebarMode, Workspace};
use crate::persist::{SessionContentSnapshot, SessionSnapshot, Snapshot, WorkspaceSnapshot};

impl AppStore {
    /// The snapshot with no leads, for tests.
    #[cfg(test)]
    #[must_use]
    pub fn snapshot(&self) -> Snapshot {
        self.snapshot_with_leads(&HashMap::new())
    }

    /// The window's tree as persisted: remote sessions are left out of the tree and listed apart, with their rows, for
    /// the next launch to show and attach again ([`super::saved_remote_rows`]), the focus set in tree order (both focus
    /// keys omitted while nothing is marked), the recency list and the flagged order (omitted while nothing is flagged)
    /// without the sessions neither place holds. Each pane keeps the lead it holds in `leads`, by pane identity
    /// (upstream's `savedLeads`): a local session's Live panes under its `leads`, an attached row's under its origin's live
    /// session names.
    #[must_use]
    pub fn snapshot_with_leads(&self, leads: &HashMap<Uuid, String>) -> Snapshot {
        let mut workspaces: Vec<WorkspaceSnapshot> = self
            .workspaces
            .iter()
            .map(|workspace| workspace_snapshot_with_leads(workspace, leads))
            .collect();
        self.shutdown_rows.merge_into(&mut workspaces);
        let focus_ids: Vec<Uuid> = self
            .workspaces
            .iter()
            .map(Workspace::id)
            .filter(|id| self.focus.ids.contains(id))
            .collect();
        let remote_sessions = self.remote_sessions_snapshot(leads);
        let attached = remote_sessions.iter().flatten().filter_map(|saved| saved.row.as_ref());
        let persistable: HashSet<Uuid> = workspaces
            .iter()
            .flat_map(|workspace| &workspace.sessions)
            .chain(attached)
            .map(|session| session.id)
            .collect();
        let recency: Vec<Uuid> = self
            .session_recency
            .items()
            .iter()
            .copied()
            .filter(|id| persistable.contains(id))
            .collect();
        let flagged_order: Vec<Uuid> = self
            .ordered_flagged_session_ids()
            .into_iter()
            .filter(|id| persistable.contains(id))
            .collect();
        Snapshot {
            selected_session_id: self.persisted_selection(&persistable, &recency),
            workspaces,
            sidebar_width: Some(self.sidebar.width),
            sidebar_visible: Some(self.sidebar.visible),
            sidebar_mode: Some(self.sidebar.mode),
            focused_workspace_ids: (!focus_ids.is_empty()).then_some(focus_ids),
            focus_enabled: self.focus.enabled.then_some(true),
            session_recency: Some(recency),
            flagged_order: (!flagged_order.is_empty()).then_some(flagged_order),
            remote_sessions,
            lost_tree: self.lost_tree.clone(),
            ..Snapshot::default()
        }
    }

    /// The selection to write. A remote window's row is not in the snapshot, so naming it would restore an empty
    /// window beside local rows: fall back to the most recent persisted session, then the first.
    fn persisted_selection(&self, persistable: &HashSet<Uuid>, recency: &[Uuid]) -> Option<Uuid> {
        let kept = self.shutdown_rows.selected().filter(|id| persistable.contains(id));
        let selected = kept.or(self.selected_session_id)?;
        if persistable.contains(&selected) {
            return Some(selected);
        }
        recency
            .first()
            .copied()
            .or_else(|| self.sessions().map(Session::id).find(|id| persistable.contains(id)))
    }

    /// Rebuilds the tree from `snapshot`, replacing the current state wholesale: fresh sessions keyed by the
    /// persisted ids (their terminals spawn on first display), duplicate workspace ids folded into the first, a
    /// repeated session id kept once, the sidebar width clamped, the flagged order kept to the flagged sessions (the
    /// ones it lacks appended in tree order), stale focus members pruned, a selection naming no
    /// session cleared, the recency order re-seeded with the selection in front, and a selection the restored focus
    /// filter hides moved into view. A reload is not a selection, so it emits no `session.selected` and settles the
    /// selected panes without a `pane.focused`, and it asks for no save of its own: only the closing repair of a
    /// hidden selection writes.
    pub fn restore(&mut self, snapshot: &Snapshot, launch_restore: bool) {
        for session in self.sessions() {
            self.dispose_session_mailboxes(session.id());
        }
        self.restoring_selection = true;
        self.fresh_workspace_id = None;
        for session in self
            .workspaces
            .iter_mut()
            .flat_map(|workspace| workspace.sessions.iter_mut())
        {
            session.teardown_surfaces();
        }
        self.workspaces = restored_workspaces(snapshot, launch_restore, &self.home);
        self.lost_tree.clone_from(&snapshot.lost_tree);
        // here and not in `session_from_snapshot`, which also rebuilds Recent Closed rows whose daemons were ended
        self.restored_leads = snapshot
            .workspaces
            .iter()
            .flat_map(|workspace| &workspace.sessions)
            .flat_map(|session| session.leads.iter().map(|(pane, lead)| (*pane, lead.clone())))
            .collect();
        self.restore_saved_remote_rows(snapshot.remote_sessions.as_deref());
        self.sidebar.width = clamp_sidebar_width(snapshot.sidebar_width.unwrap_or(SIDEBAR_WIDTH_DEFAULT));
        self.sidebar.visible = snapshot.sidebar_visible.unwrap_or(true);
        self.sidebar.mode = snapshot.sidebar_mode.unwrap_or(SidebarMode::Tree);
        self.restore_flagged_order(snapshot.flagged_order.as_deref(), &HashSet::new());
        self.restore_focus_ids(
            snapshot.focused_workspace_ids.as_deref().unwrap_or_default(),
            snapshot.focus_enabled.unwrap_or(false),
        );
        let selected = snapshot.selected_session_id.filter(|id| self.session(*id).is_some());
        self.selected_session_id = selected;
        self.replace_sidebar_selection(selected);
        let restored: HashSet<Uuid> = self.sessions().map(Session::id).collect();
        let seed = snapshot
            .session_recency
            .iter()
            .flatten()
            .copied()
            .filter(|id| restored.contains(id));
        self.session_recency = RecencyStack::new(RECENCY_LIMIT, seed);
        self.record_recency();
        self.reselect_if_selection_hidden();
        self.restoring_selection = false;
        // a reload is not a pane selection either
        self.rebaseline_pane_focus();
    }

    /// A saved focus set, pruned to the workspaces present; enabled only with a member left.
    pub(crate) fn restore_focus_ids(&mut self, ids: &[Uuid], enabled: bool) {
        let present: HashSet<Uuid> = self.workspaces.iter().map(Workspace::id).collect();
        self.focus.ids = ids.iter().copied().filter(|id| present.contains(id)).collect();
        self.focus.enabled = enabled && !self.focus.ids.is_empty();
    }
}

fn restored_workspaces(snapshot: &Snapshot, launch_restore: bool, home: &str) -> Vec<Workspace> {
    let mut seen: HashSet<Uuid> = HashSet::new();
    let mut restored: Vec<Workspace> = Vec::new();
    for persisted in &snapshot.workspaces {
        let sessions: Vec<Session> = persisted
            .sessions
            .iter()
            .filter(|session| seen.insert(session.id))
            .map(|session| session_from_snapshot(session, launch_restore, home))
            .collect();
        let root = persisted.root == Some(true);
        // a second root folds into the first, as a repeated workspace id does
        if let Some(existing) = restored
            .iter_mut()
            .find(|workspace| workspace.id() == persisted.id || (root && workspace.is_root()))
        {
            existing.sessions.extend(sessions);
            continue;
        }
        let mut workspace = workspace_shell_from(persisted);
        workspace.sessions = sessions;
        workspace.is_expanded = !persisted.collapsed.unwrap_or(false);
        workspace.tint = persisted.tint;
        restored.push(workspace);
    }
    // after the folding, so a group split across two copies of a workspace comes back whole
    for workspace in &mut restored {
        workspace.sessions = regrouped_companions(std::mem::take(&mut workspace.sessions));
    }
    restored
}

/// An empty workspace with a snapshot's id, name and root mark.
fn workspace_shell_from(snapshot: &WorkspaceSnapshot) -> Workspace {
    if snapshot.root == Some(true) {
        Workspace::root_with_id(snapshot.id)
    } else {
        Workspace::with_id(snapshot.id, snapshot.name.clone())
    }
}

/// Rebuilds one workspace with nothing armed (upstream's `workspace(from:)`, an Open Recent reopen); its file pages'
/// grants are checked against `home`. Its companions stay as saved: the reopen places them, as a parent can be open in
/// another workspace.
pub(crate) fn workspace_from_snapshot(snapshot: &WorkspaceSnapshot, home: &str) -> Workspace {
    let mut workspace = workspace_shell_from(snapshot);
    workspace.sessions = snapshot
        .sessions
        .iter()
        .map(|session| session_from_snapshot(session, false, home))
        .collect();
    workspace.is_expanded = !snapshot.collapsed.unwrap_or(false);
    workspace.tint = snapshot.tint;
    workspace
}

/// One workspace as persisted: its local sessions, and the collapsed flag only when collapsed, so an all-expanded
/// tree writes what a legacy snapshot held.
#[must_use]
pub fn workspace_snapshot(workspace: &Workspace) -> WorkspaceSnapshot {
    workspace_snapshot_with_leads(workspace, &HashMap::new())
}

/// [`workspace_snapshot`] with each local session's [`SessionSnapshot::leads`] taken from `leads`.
fn workspace_snapshot_with_leads(workspace: &Workspace, leads: &HashMap<Uuid, String>) -> WorkspaceSnapshot {
    WorkspaceSnapshot {
        id: workspace.id(),
        name: workspace.name.clone(),
        sessions: workspace
            .sessions
            .iter()
            .filter(|session| session.is_persistable())
            .map(|session| SessionSnapshot {
                leads: session
                    .locally_managed_pane_identities()
                    .into_iter()
                    .filter_map(|pane| Some((pane, leads.get(&pane)?.clone())))
                    .collect(),
                ..session_snapshot(session)
            })
            .collect(),
        collapsed: (!workspace.is_expanded).then_some(true),
        tint: workspace.tint,
        root: workspace.is_root().then_some(true),
    }
}

/// One session as persisted. The pending restore slots are never written; for a terminal session `isSplit` and
/// `flagged` always are, the split fields only while a split exists, the hold flags only when set. A page session
/// writes its row fields and its page and no pane fields ([`page_session_snapshot`]).
#[must_use]
pub fn session_snapshot(session: &Session) -> SessionSnapshot {
    if session.content() == SessionContent::Page {
        return page_session_snapshot(session);
    }
    let exists = session.split.exists;
    SessionSnapshot {
        id: session.id(),
        pane_identity: Some(session.pane_identity),
        split_pane_identity: session.split_pane_identity.filter(|_| exists),
        custom_name: session.custom_name.clone(),
        cwd: session.effective_cwd().to_owned(),
        is_split: Some(session.split.shown),
        has_split: exists.then_some(true),
        split_focused: (exists && session.split.focused).then_some(true),
        split_axis: exists.then_some(session.split.axis),
        font_size: session.font_size,
        split_cwd: session.split_cwd.clone().or_else(|| session.initial_split_cwd.clone()),
        split_ratio: session.split.ratio,
        flagged: Some(session.flagged),
        foreground_command: session.saved_foreground(StatusPane::Left).cloned(),
        split_foreground_command: session.saved_foreground(StatusPane::Right).cloned(),
        shell_profile: session.shell_profile.clone(),
        split_shell_profile: session.split_shell_profile.clone(),
        initial_command: session.launch.command.clone(),
        command_wait: session.launch.wait.then_some(true),
        split_initial_command: session.split_launch.command.clone(),
        split_command_wait: session.split_launch.wait.then_some(true),
        initial_argv: session.launch.argv.clone(),
        split_initial_argv: session.split_launch.argv.clone(),
        background_watermark: session.background_watermark.clone(),
        pane_backgrounds: session.pane_backgrounds.persisted(),
        restore_command: session.restore.command.clone(),
        split_restore_command: session.split_restore.command.clone(),
        agent_ended: session.restore.agent_ended.then_some(true),
        split_agent_ended: session.split_restore.agent_ended.then_some(true),
        context: session.context.clone(),
        last_selected_at: session.last_selected_at.map(crate::projection::epoch_seconds),
        tint: session.tint,
        parent_id: session.parent_id(),
        collapsed: (!session.companion.expanded).then_some(true),
        pages: session_pages(session),
        content: None,
        ended: session.ended.then_some(true),
        scratch_pane_identity: session.live_scratch_identity,
        leads: BTreeMap::new(),
    }
}

/// A page session as persisted (upstream's page branch of `sessionSnapshot`): its row fields and its page, and no pane
/// identity a daemon claim could read, as a page owns no pane.
fn page_session_snapshot(session: &Session) -> SessionSnapshot {
    SessionSnapshot {
        custom_name: session.custom_name.clone(),
        flagged: Some(session.flagged),
        context: session.context.clone(),
        last_selected_at: session.last_selected_at.map(crate::projection::epoch_seconds),
        tint: session.tint,
        parent_id: session.parent_id(),
        collapsed: (!session.companion.expanded).then_some(true),
        pages: session_pages(session),
        content: Some(SessionContentSnapshot::Page),
        ..SessionSnapshot::new(session.id(), session.effective_cwd())
    }
}

/// Rebuilds a page session in any restore mode (upstream's `pageSession(from:)`): its row fields, then its page
/// ([`restore_row_page`]).
fn page_session_from_snapshot(snapshot: &SessionSnapshot, home: &str) -> Session {
    let mut session = Session::new(SessionSeed {
        id: Some(snapshot.id),
        initial_cwd: snapshot.cwd.clone(),
        custom_name: snapshot.custom_name.clone(),
        parent_id: snapshot.parent_id,
        content: SessionContent::Page,
        ..SessionSeed::default()
    });
    session.companion.expanded = !snapshot.collapsed.unwrap_or(false);
    session.flagged = snapshot.flagged.unwrap_or(false);
    session.context.clone_from(&snapshot.context);
    session.tint = snapshot.tint;
    session.last_selected_at = snapshot.last_selected_at.and_then(crate::projection::system_time);
    session.was_restored = true;
    restore_row_page(&mut session, snapshot.pages.as_deref().unwrap_or_default(), home);
    session
}

/// A pane's persisted copied argv, kept only beside the creation command it stands for and never empty: a stray or
/// empty one would start a program the pane was not created with.
fn copied_argv(command: Option<&String>, argv: Option<&Vec<String>>) -> Option<Vec<String>> {
    argv.filter(|argv| command.is_some() && !argv.is_empty()).cloned()
}

/// Rebuilds one session, its companion link as persisted: the workspace's regrouping drops one naming no top-level
/// session. A hidden split keeps its identity and restore state, so showing it reattaches the surviving
/// daemon; its focused pane comes back from `splitFocused` (a legacy snapshot without it, on the primary). Missing pane
/// identities (a legacy snapshot) are minted. Its pages open again in their slots under fresh ids, the entries that no longer check out dropped (a file
/// page's grant checked against `home`). A page session comes back as one in every restore mode.
#[must_use]
pub fn session_from_snapshot(snapshot: &SessionSnapshot, launch_restore: bool, home: &str) -> Session {
    if snapshot.content == Some(SessionContentSnapshot::Page) {
        return page_session_from_snapshot(snapshot, home);
    }
    let has_split = snapshot.has_any_split();
    let mut session = Session::new(SessionSeed {
        id: Some(snapshot.id),
        initial_cwd: snapshot.cwd.clone(),
        custom_name: snapshot.custom_name.clone(),
        pane_identity: Some(snapshot.pane_identity.unwrap_or_else(Uuid::new_v4)),
        split_pane_identity: has_split.then(|| snapshot.split_pane_identity.unwrap_or_else(Uuid::new_v4)),
        remote_host: None,
        parent_id: snapshot.parent_id,
        ..SessionSeed::default()
    });
    session.companion.expanded = !snapshot.collapsed.unwrap_or(false);
    session.ended = snapshot.ended.unwrap_or(false);
    session.live_scratch_identity = snapshot.scratch_pane_identity;
    session.split.shown = snapshot.is_split.unwrap_or(false);
    session.split.exists = has_split;
    session.split.focused = has_split && snapshot.split_focused.unwrap_or(false);
    session.split.axis = if has_split {
        snapshot.split_axis.unwrap_or_default()
    } else {
        SplitAxis::LeftRight
    };
    session.split.ratio = snapshot.split_ratio.map(clamp_split_ratio);
    session.font_size = snapshot.font_size;
    session.initial_split_cwd.clone_from(&snapshot.split_cwd);
    session.flagged = snapshot.flagged.unwrap_or(false);
    session.context.clone_from(&snapshot.context);
    session.tint = snapshot.tint;
    session.last_selected_at = snapshot.last_selected_at.and_then(crate::projection::system_time);
    // a hand-edited profile that is not well formed (a relative executable, a variable name holding `=`) never runs
    let valid = crate::shell_profiles::ShellProfile::valid;
    session.shell_profile = snapshot.shell_profile.clone().filter(valid);
    session.split_shell_profile = snapshot.split_shell_profile.clone().filter(valid);
    session.launch.command.clone_from(&snapshot.initial_command);
    session.launch.wait = snapshot.command_wait.unwrap_or(false);
    session.launch.argv = copied_argv(snapshot.initial_command.as_ref(), snapshot.initial_argv.as_ref());
    if has_split {
        session.split_launch.command.clone_from(&snapshot.split_initial_command);
        session.split_launch.wait = snapshot.split_command_wait.unwrap_or(false);
        session.split_launch.argv = copied_argv(
            snapshot.split_initial_command.as_ref(),
            snapshot.split_initial_argv.as_ref(),
        );
        session
            .split_restore
            .command
            .clone_from(&snapshot.split_restore_command);
        session.split_restore.agent_ended = snapshot.split_agent_ended.unwrap_or(false);
    }
    session.was_restored = true;
    session.background_watermark.clone_from(&snapshot.background_watermark);
    let panes = snapshot.pane_backgrounds.as_ref();
    session.pane_backgrounds = PaneBackgrounds {
        left: panes.and_then(|panes| panes.left.clone()),
        right: panes.and_then(|panes| panes.right.clone()).filter(|_| has_split),
        scratch: None,
    };
    session.restore.command.clone_from(&snapshot.restore_command);
    session.restore.agent_ended = snapshot.agent_ended.unwrap_or(false);
    if launch_restore {
        arm_launch_restore(&mut session, snapshot);
    }
    restore_pages(&mut session, snapshot.pages.as_deref().unwrap_or_default(), home);
    session
}

/// Arms what the panes run again in this launch: the captured command and the pinned one.
fn arm_launch_restore(session: &mut Session, snapshot: &SessionSnapshot) {
    session
        .restore
        .pending_foreground
        .clone_from(&snapshot.foreground_command);
    session.restore.pending_command.clone_from(&snapshot.restore_command);
    if !session.split.exists {
        return;
    }
    session
        .split_restore
        .pending_foreground
        .clone_from(&snapshot.split_foreground_command);
    if snapshot.split_foreground_command.is_some() {
        // without a directory of its own the split would start wherever the main pane is once it is shown
        session.initial_split_cwd.get_or_insert_with(|| snapshot.cwd.clone());
    }
    session
        .split_restore
        .pending_command
        .clone_from(&session.split_restore.command);
}

#[cfg(test)]
mod lifecycle_tests {
    use super::{session_from_snapshot, session_snapshot};
    use crate::model::{NewSession, WindowLibrary};
    use crate::shell_profiles::ShellProfile;

    #[test]
    fn profile_is_persisted_and_inherited_by_splits_and_duplicates_after_default_changes() {
        let bash = ShellProfile::new("git-bash", "Git Bash", "C:/Git/bin/bash.exe".into(), &["-li"]);
        let powershell = ShellProfile::new("powershell", "PowerShell", "C:/Tools/pwsh.exe".into(), &["-NoLogo"]);
        let mut library = WindowLibrary::new("/home/user");
        library.set_default_shell_profile(Some(bash.clone()));
        let window = library.new_window(None);
        let id = library.store(window).unwrap().selected_session_id().unwrap();
        library.set_default_shell_profile(Some(powershell.clone()));
        let store = library.store_mut(window).unwrap();
        store.set_split_visibility(id, true, None);
        let session = store.session(id).unwrap();
        assert_eq!(session.shell_profile.as_ref(), Some(&bash));
        assert_eq!(session.split_shell_profile.as_ref(), Some(&bash));
        let snapshot = session_snapshot(session);
        let json = serde_json::to_string(&snapshot).unwrap();
        let restored = session_from_snapshot(&serde_json::from_str(&json).unwrap(), true, "/home/user");
        assert_eq!(restored.shell_profile.as_ref(), Some(&bash));
        assert_eq!(restored.split_shell_profile.as_ref(), Some(&bash));
        let copy = store.duplicate_session(id, "/home/user").unwrap();
        assert_eq!(store.session(copy).unwrap().shell_profile.as_ref(), Some(&bash));
        let workspace = store.current_workspace_id().unwrap();
        let fresh = store.add_session(workspace, NewSession::at_cwd("/tmp")).unwrap();
        assert_eq!(store.session(fresh).unwrap().shell_profile.as_ref(), Some(&powershell));
    }

    #[test]
    fn companion_copies_and_pane_swaps_keep_each_panes_shell_profile() {
        use crate::model::{CompanionCopy, PaneCopy, SplitAxis};
        let bash = ShellProfile::new("bash", "Git Bash", "C:/Git/bin/bash.exe".into(), &[]);
        let pwsh = ShellProfile::new("pwsh", "PowerShell", "C:/Tools/pwsh.exe".into(), &[]);
        let mut library = WindowLibrary::new("/home/user");
        library.set_default_shell_profile(Some(bash.clone()));
        let window = library.new_window(None);
        let store = library.store_mut(window).unwrap();
        let id = store.selected_session_id().unwrap();
        store.set_split_visibility(id, true, None);
        store.session_mut(id).unwrap().split_shell_profile = Some(pwsh.clone());
        let pane = PaneCopy {
            cwd: "/tmp".into(),
            command: None,
            argv: None,
        };
        let copy = store
            .duplicate_as_companion(
                id,
                CompanionCopy {
                    left: pane.clone(),
                    right: Some(pane),
                    axis: SplitAxis::LeftRight,
                    ratio: None,
                    select: false,
                },
                "/home/user",
            )
            .unwrap();
        assert_eq!(store.session(copy).unwrap().shell_profile.as_ref(), Some(&bash));
        assert_eq!(store.session(copy).unwrap().split_shell_profile.as_ref(), Some(&pwsh));
        let session = store.session_mut(copy).unwrap();
        session
            .surface
            .replace(Box::new(ngterm_host::fakes::FakeSurface::new("left")));
        session
            .split_surface
            .replace(Box::new(ngterm_host::fakes::FakeSurface::new("right")));
        store.swap_panes(copy).unwrap();
        assert_eq!(store.session(copy).unwrap().shell_profile.as_ref(), Some(&pwsh));
        assert_eq!(store.session(copy).unwrap().split_shell_profile.as_ref(), Some(&bash));
        store.close_split(copy);
        assert_eq!(store.session(copy).unwrap().split_shell_profile, None);
        assert_eq!(store.session(copy).unwrap().shell_profile.as_ref(), Some(&pwsh));
    }

    #[test]
    fn malformed_profiles_in_a_snapshot_or_the_settings_are_dropped() {
        let mut relative = ShellProfile::new("rel", "Relative", "bash.exe".into(), &[]);
        let mut snapshot = crate::persist::SessionSnapshot::new(uuid::Uuid::new_v4(), "/tmp");
        snapshot.shell_profile = Some(relative.clone());
        relative.executable = "C:/Git/bin/bash.exe".into();
        relative.env.insert("PATH=x;".into(), "y".into());
        snapshot.split_shell_profile = Some(relative.clone());
        let session = session_from_snapshot(&snapshot, true, "/tmp");
        assert_eq!((session.shell_profile, session.split_shell_profile), (None, None));
        let mut library = WindowLibrary::new("/home/user");
        library.set_default_shell_profile(Some(relative));
        let window = library.new_window(None);
        let store = library.store(window).unwrap();
        let id = store.selected_session_id().unwrap();
        assert_eq!(store.session(id).unwrap().shell_profile, None);
    }

    #[test]
    fn legacy_snapshots_keep_using_the_config_shell() {
        let snapshot = crate::persist::SessionSnapshot::new(uuid::Uuid::new_v4(), "/tmp");
        let session = session_from_snapshot(&snapshot, true, "/tmp");
        assert_eq!(session.shell_profile, None);
        assert!(
            !serde_json::to_string(&session_snapshot(&session))
                .unwrap()
                .contains("shellProfile")
        );
    }
}
