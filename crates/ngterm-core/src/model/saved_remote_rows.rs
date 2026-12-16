//! The rows attached from other machines as a window's snapshot keeps them (upstream's `AppStore+AttachedRestore.swift`
//! and `AttachedSnapshot.swift`). A restore puts each back in the tree at once, bound to the origin session it showed,
//! and the core attaches it (`remote::relaunch`). An entry written by a build that saved no row (`row` absent) cannot
//! be shown before its machine lists the session: it is held here until it attaches or is dropped, and written again as
//! read.
//!
//! A row is placed by the local row before it, which a restore brings back under the same id, and by its order among
//! the remote rows after that one: an index would count rows a restore never brings back (pages, other remote rows)
//! and shift whenever another saved row is dropped.

use std::collections::{BTreeMap, HashMap, HashSet};

use uuid::Uuid;

use super::background::PaneBackgrounds;
use super::companions::{SessionContent, regrouped_companions};
use super::pane::clamp_split_ratio;
use super::remote_presentation::{RemoteBinding, RemoteConnection, RemoteOrigin, RemotePresentationState};
use super::session::{Session, SessionSeed};
use super::store::AppStore;
use super::workspace::Workspace;
use crate::persist::{RemotePaneSnapshot, RemoteSessionSnapshot, SessionSnapshot};
use crate::remote::peer::RemotePeer;

/// Where a reattached row was saved: the local row it followed and its order after that one. Kept so the next
/// snapshot writes the same order and a later saved row of the same run goes in before it.
pub(crate) type SavedPlace = (Option<Uuid>, usize);

impl AppStore {
    /// What the snapshot writes: the attached rows in tree order, then the saved rows still waiting whose
    /// workspace is still here and that no attached row shows. `None` when there is neither, so a window with no
    /// remote row writes what it did before.
    pub(crate) fn remote_sessions_snapshot(&self, leads: &HashMap<Uuid, String>) -> Option<Vec<RemoteSessionSnapshot>> {
        let mut rows: Vec<RemoteSessionSnapshot> = self
            .workspaces
            .iter()
            .flat_map(|workspace| self.attached_rows(workspace, leads))
            .collect();
        let attached: HashSet<(String, String)> = rows.iter().map(saved_key).collect();
        rows.extend(
            self.saved_remote_rows
                .iter()
                .filter(|row| self.workspace(row.workspace_id).is_some() && !attached.contains(&saved_key(row)))
                .cloned(),
        );
        (!rows.is_empty()).then_some(rows)
    }

    /// Takes the saved rows a restore read: each goes back in the tree where it stood, and one that an older build
    /// wrote without its row waits for its machine, each machine's session once. A row saved ended is dropped, as its
    /// origin session is gone.
    pub(crate) fn restore_saved_remote_rows(&mut self, rows: Option<&[RemoteSessionSnapshot]>) {
        self.saved_remote_rows.clear();
        self.reattached_places.clear();
        let mut waiting: HashSet<(String, String)> = HashSet::new();
        for saved in rows.unwrap_or_default() {
            if let Some(session) = attached_session(saved, &self.home) {
                self.place_attached_row(saved, session);
            } else if waiting.insert(saved_key(saved)) {
                self.saved_remote_rows.push(saved.clone());
            }
        }
        for workspace in &mut self.workspaces {
            workspace.sessions = regrouped_companions(std::mem::take(&mut workspace.sessions));
        }
    }

    fn place_attached_row(&mut self, saved: &RemoteSessionSnapshot, session: Session) {
        let id = session.id();
        let ended = saved.row.as_ref().is_some_and(|row| row.ended == Some(true));
        if ended || self.session(id).is_some() {
            return;
        }
        let Some(at) = self.saved_remote_row_index(saved) else {
            return;
        };
        let leads = saved.leads.as_ref();
        self.restored_leads
            .extend(saved.panes.iter().flatten().filter_map(|pane| {
                let lead = leads?.get(&pane.daemon)?;
                Some((pane.pane, lead.clone()))
            }));
        if let Some(workspace) = self.workspaces.iter_mut().find(|at| at.id() == saved.workspace_id) {
            workspace.sessions.insert(at, session);
            self.reattached_places.insert(id, (saved.after_session_id, saved.order));
        }
    }

    /// The saved rows still waiting to attach again.
    #[must_use]
    pub fn saved_remote_rows(&self) -> &[RemoteSessionSnapshot] {
        &self.saved_remote_rows
    }

    /// Drops `host`'s saved row of `session`, whether it attached (here or by hand), is gone or cannot attach;
    /// whether there was one.
    pub(crate) fn forget_saved_remote_row(&mut self, host: &str, session: &str) -> bool {
        let before = self.saved_remote_rows.len();
        self.saved_remote_rows
            .retain(|row| !(row.host == host && row.session_id == session));
        before != self.saved_remote_rows.len()
    }

    /// `peer` on `host` could not be listed at `now` (epoch seconds): its saved rows start waiting if they were not
    /// already, and with a `limit`, the ones that have waited longer than that many seconds are dropped. The names of
    /// the dropped rows.
    pub(crate) fn wait_saved_remote_rows(
        &mut self,
        (host, peer): (&str, RemotePeer),
        now: f64,
        limit: Option<f64>,
    ) -> Vec<String> {
        let mut expired = Vec::new();
        self.saved_remote_rows.retain_mut(|row| {
            if row.host != host || row.peer() != peer {
                return true;
            }
            let since = *row.waiting_since.get_or_insert(now);
            if limit.is_some_and(|limit| now - since > limit) {
                expired.push(row.name.clone());
                return false;
            }
            true
        });
        expired
    }

    /// Records where `row`, a row just attached again, was saved.
    pub(crate) fn record_reattached_place(&mut self, row: Uuid, place: SavedPlace) {
        self.reattached_places.insert(row, place);
    }

    /// Where saved top-level row `row` goes back among its workspace's rows: after the local row it followed (at the
    /// workspace's start when it followed none, at its end when that row is gone), past the rows no restore brings
    /// back that follow it, but before a row attached again from the same run with a later order. `None` when its
    /// workspace is gone.
    pub(crate) fn saved_remote_row_index(&self, row: &RemoteSessionSnapshot) -> Option<usize> {
        let sessions = &self.workspace(row.workspace_id)?.sessions;
        let mut at = match row.after_session_id {
            None => 0,
            Some(anchor) => sessions
                .iter()
                .position(|session| session.id() == anchor)
                .map_or(sessions.len(), |anchor| anchor + 1),
        };
        while let Some(next) = sessions.get(at).filter(|next| !next.is_persistable()) {
            let later = self
                .reattached_places
                .get(&next.id())
                .is_some_and(|(after, order)| *after == row.after_session_id && *order > row.order);
            if later {
                break;
            }
            at += 1;
        }
        Some(at)
    }

    /// `workspace`'s attached rows as saved rows: a remote window's row and one without its origin cannot be attached
    /// again. A row attached again from a saved one keeps its saved order while it still follows the same local row.
    fn attached_rows(&self, workspace: &Workspace, leads: &HashMap<Uuid, String>) -> Vec<RemoteSessionSnapshot> {
        let parents: HashMap<Uuid, &str> = workspace
            .sessions
            .iter()
            .filter_map(|row| remote_origin(row).map(|(_, session)| (row.id(), session)))
            .collect();
        let mut rows = Vec::new();
        let mut after: Option<Uuid> = None;
        let mut next_order = 0;
        for row in &workspace.sessions {
            if row.is_persistable() {
                after = Some(row.id());
                next_order = 0;
                continue;
            }
            let Some((origin, session)) = remote_origin(row) else {
                continue;
            };
            let kept = self
                .reattached_places
                .get(&row.id())
                .filter(|(saved_after, _)| *saved_after == after)
                .map(|(_, order)| *order);
            let order = kept.map_or(next_order, |kept| kept.max(next_order));
            next_order = order + 1;
            rows.push(RemoteSessionSnapshot {
                host: origin.host.clone(),
                session_id: session.to_owned(),
                name: origin.session_name.clone(),
                local_name: row
                    .remote_presentation()
                    .filter(|state| state.name_overridden)
                    .map(|_| row.custom_name.clone().unwrap_or_default()),
                workspace_id: workspace.id(),
                after_session_id: after,
                order,
                parent_session_id: row
                    .parent_id()
                    .and_then(|parent| parents.get(&parent))
                    .map(|parent| (*parent).to_owned()),
                waiting_since: None,
                peer: Some(origin.endpoint.peer()).filter(|peer| *peer != RemotePeer::Ngterm),
                followed_companions: row
                    .remote_presentation()
                    .and_then(super::remote_presentation::RemotePresentationState::followed_companions_snapshot),
                companions_baselined: row
                    .remote_presentation()
                    .is_some_and(|state| state.companions_baselined)
                    .then_some(true),
                endpoint: Some(origin.endpoint.clone()),
                leads: attached_leads(row, leads),
                row: Some(attached_row_snapshot(row, &self.home)),
                panes: attached_panes(row),
                presentation_version: row
                    .remote_presentation()
                    .and_then(|state| state.binding.presentation_version),
                headless: row
                    .remote_presentation()
                    .is_some_and(|state| state.binding.origin_headless)
                    .then_some(true),
                page: (row.content() == SessionContent::Page).then_some(true),
            });
        }
        rows
    }
}

/// The leads `leads` holds for `row`'s panes, by the origin's live session behind each; `None` for none.
fn attached_leads(row: &Session, leads: &HashMap<Uuid, String>) -> Option<BTreeMap<String, String>> {
    let saved: BTreeMap<String, String> = row
        .remote_presentation()?
        .binding
        .daemons_by_pane()
        .iter()
        .filter_map(|(pane, daemon)| Some((daemon.clone(), leads.get(pane)?.clone())))
        .collect();
    (!saved.is_empty()).then_some(saved)
}

/// The origin's live session behind each of `row`'s panes, in a fixed order; `None` for a page row.
fn attached_panes(row: &Session) -> Option<Vec<RemotePaneSnapshot>> {
    let mut panes: Vec<RemotePaneSnapshot> = row
        .remote_presentation()?
        .binding
        .daemons_by_pane()
        .iter()
        .map(|(pane, daemon)| RemotePaneSnapshot {
            pane: *pane,
            daemon: daemon.clone(),
        })
        .collect();
    panes.sort_by(|a, b| a.daemon.cmp(&b.daemon));
    (!panes.is_empty()).then_some(panes)
}

/// Attached row `row`'s own state (upstream's `attachedSessionSnapshot`), never a command, a page source or a directory
/// of the other machine.
fn attached_row_snapshot(row: &Session, home: &str) -> SessionSnapshot {
    let terminal = row.content() == SessionContent::Terminal;
    let split = terminal && row.split.exists;
    SessionSnapshot {
        pane_identity: terminal.then_some(row.pane_identity),
        split_pane_identity: row.split_pane_identity.filter(|_| split),
        custom_name: row.custom_name.clone(),
        is_split: split.then_some(row.split.shown),
        has_split: split.then_some(true),
        split_focused: (split && row.split.focused).then_some(true),
        split_axis: split.then_some(row.split.axis),
        split_ratio: row.split.ratio.filter(|_| split),
        font_size: row.font_size,
        flagged: Some(row.flagged),
        background_watermark: row.background_watermark.clone(),
        pane_backgrounds: row.pane_backgrounds.persisted(),
        context: row.context.clone(),
        last_selected_at: row.last_selected_at.map(crate::projection::epoch_seconds),
        tint: row.tint,
        parent_id: row.parent_id(),
        collapsed: (!row.companion.expanded).then_some(true),
        ended: row.ended.then_some(true),
        ..SessionSnapshot::new(row.id(), home)
    }
}

/// Rebuilds a saved attached row bound to its origin session (upstream's `attachedSession(from:)`), its panes' attaches
/// left to the core; `None` for an entry that does not say how to attach it. A split the binding does not name is
/// dropped. A page row waits for its origin to hand the page over.
fn attached_session(saved: &RemoteSessionSnapshot, home: &str) -> Option<Session> {
    let row = saved.row.as_ref()?;
    let endpoint = saved.endpoint.clone()?;
    let page = saved.page == Some(true);
    let mut daemons: HashMap<Uuid, String> = HashMap::new();
    for pane in saved.panes.iter().flatten().filter(|_| !page) {
        daemons.entry(pane.pane).or_insert_with(|| pane.daemon.clone());
    }
    let primary = row.pane_identity.filter(|pane| daemons.contains_key(pane));
    if !page && primary.is_none() {
        return None;
    }
    let split = row
        .split_pane_identity
        .filter(|pane| row.has_any_split() && daemons.contains_key(pane));
    let mut session = Session::new(SessionSeed {
        id: Some(row.id),
        initial_cwd: home.to_owned(),
        custom_name: row.custom_name.clone(),
        pane_identity: primary,
        split_pane_identity: split,
        remote_host: Some(saved.host.clone()),
        remote_session_id: Some(saved.session_id.clone()),
        parent_id: row.parent_id,
        content: if page {
            SessionContent::Page
        } else {
            SessionContent::Terminal
        },
    });
    restore_view(&mut session, row);
    let origin = RemoteOrigin {
        host: saved.host.clone(),
        endpoint,
        session_name: saved.name.clone(),
    };
    let mut binding = RemoteBinding::new(
        saved.session_id.clone(),
        daemons,
        saved.presentation_version,
        Some(origin),
    );
    binding.origin_headless = saved.headless == Some(true);
    let mut state = RemotePresentationState::new(binding);
    if page {
        state.connection = RemoteConnection::Connecting;
    }
    state.awaits_origin_check = true;
    state.name_overridden = saved.local_name.is_some();
    state.followed_companions = saved.followed_companions.iter().flatten().cloned().collect();
    state.companions_baselined = saved.companions_baselined == Some(true);
    session.remote_presentation = Some(state);
    Some(session)
}

fn restore_view(session: &mut Session, row: &SessionSnapshot) {
    let split = session.split_pane_identity.is_some();
    session.split.exists = split;
    session.split.shown = split && row.is_split == Some(true);
    session.split.focused = split && row.split_focused == Some(true);
    session.split.axis = row.split_axis.filter(|_| split).unwrap_or_default();
    session.split.ratio = row.split_ratio.map(clamp_split_ratio);
    session.font_size = row.font_size;
    session.flagged = row.flagged.unwrap_or(false);
    session.context.clone_from(&row.context);
    session.tint = row.tint;
    session.companion.expanded = !row.collapsed.unwrap_or(false);
    session.last_selected_at = row.last_selected_at.and_then(crate::projection::system_time);
    session.background_watermark.clone_from(&row.background_watermark);
    let panes = row.pane_backgrounds.as_ref();
    session.pane_backgrounds = PaneBackgrounds {
        left: panes.and_then(|panes| panes.left.clone()),
        right: panes.and_then(|panes| panes.right.clone()).filter(|_| split),
        scratch: None,
    };
}

/// An attached row's origin and the origin's id of its session; `None` for a local row, a remote window's row or a row
/// bound without an origin.
fn remote_origin(row: &Session) -> Option<(&super::remote_presentation::RemoteOrigin, &str)> {
    row.remote_host()?;
    let binding = &row.remote_presentation()?.binding;
    if binding.catalog_owned {
        return None;
    }
    Some((binding.origin.as_ref()?, binding.remote_session_id.as_str()))
}

fn saved_key(row: &RemoteSessionSnapshot) -> (String, String) {
    (row.host.clone(), row.session_id.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::NewSession;

    fn saved_ids(rows: &[RemoteSessionSnapshot]) -> Vec<&str> {
        rows.iter().map(|row| row.session_id.as_str()).collect()
    }

    fn saved(session: &str, workspace: Uuid, after: Option<Uuid>, order: usize) -> RemoteSessionSnapshot {
        RemoteSessionSnapshot {
            leads: None,
            host: "studio".to_owned(),
            session_id: session.to_owned(),
            name: session.to_lowercase(),
            local_name: None,
            workspace_id: workspace,
            after_session_id: after,
            order,
            parent_session_id: None,
            waiting_since: None,
            peer: None,
            followed_companions: None,
            companions_baselined: None,
            endpoint: None,
            ..crate::persist::RemoteSessionSnapshot::default()
        }
    }

    /// A window with one workspace of `count` local rows.
    fn window(count: usize) -> (AppStore, Uuid, Vec<Uuid>) {
        let mut store = AppStore::new();
        let workspace = store.add_workspace("work");
        let rows = (0..count)
            .map(|_| store.add_session(workspace, NewSession::at_cwd("/tmp")).unwrap())
            .collect();
        (store, workspace, rows)
    }

    #[test]
    fn a_restore_keeps_each_saved_session_once_and_a_snapshot_writes_the_ones_still_waiting() {
        let (mut store, workspace, _) = window(1);
        store.restore_saved_remote_rows(Some(&[
            saved("A", workspace, None, 0),
            saved("A", workspace, None, 3),
            saved("B", workspace, None, 1),
            saved("C", Uuid::from_u128(9), None, 0),
        ]));
        assert_eq!(saved_ids(store.saved_remote_rows()), ["A", "B", "C"]);
        assert_eq!(
            store
                .remote_sessions_snapshot(&std::collections::HashMap::new())
                .as_deref()
                .map(saved_ids),
            Some(vec!["A", "B"]),
            "a row whose workspace is gone is not written"
        );
        assert!(store.forget_saved_remote_row("studio", "A"));
        assert!(!store.forget_saved_remote_row("studio", "A"));
        assert!(!store.forget_saved_remote_row("other", "B"));
        store.forget_saved_remote_row("studio", "B");
        store.forget_saved_remote_row("studio", "C");
        assert_eq!(store.remote_sessions_snapshot(&std::collections::HashMap::new()), None);
    }

    #[test]
    fn a_saved_row_goes_back_after_the_local_row_it_followed() {
        let (store, workspace, rows) = window(3);
        let index = |row: &RemoteSessionSnapshot| store.saved_remote_row_index(row);
        assert_eq!(index(&saved("A", workspace, None, 0)), Some(0));
        assert_eq!(index(&saved("A", workspace, Some(rows[1]), 4)), Some(2));
        assert_eq!(
            index(&saved("A", workspace, Some(Uuid::from_u128(7)), 0)),
            Some(3),
            "its local row is gone"
        );
        assert_eq!(
            index(&saved("A", Uuid::from_u128(8), None, 0)),
            None,
            "its workspace is gone"
        );
    }

    #[test]
    fn a_machine_that_keeps_failing_drops_its_rows_once_they_waited_past_the_limit() {
        let (mut store, workspace, _) = window(1);
        let mut other = saved("B", workspace, None, 1);
        other.host = "other".to_owned();
        let mut agterm = saved("C", workspace, None, 2);
        agterm.peer = Some(RemotePeer::Agterm);
        store.restore_saved_remote_rows(Some(&[saved("A", workspace, None, 0), other, agterm]));
        assert!(
            store
                .wait_saved_remote_rows(("studio", RemotePeer::Ngterm), 100.0, Some(50.0))
                .is_empty()
        );
        assert_eq!(store.saved_remote_rows()[0].waiting_since, Some(100.0));
        assert!(
            store
                .wait_saved_remote_rows(("studio", RemotePeer::Ngterm), 150.0, Some(50.0))
                .is_empty(),
            "the first failure starts the wait"
        );
        assert!(
            store
                .wait_saved_remote_rows(("studio", RemotePeer::Ngterm), 900.0, None)
                .is_empty(),
            "no limit drops nothing"
        );
        assert_eq!(
            store.wait_saved_remote_rows(("studio", RemotePeer::Ngterm), 151.0, Some(50.0)),
            ["a"]
        );
        assert_eq!(
            saved_ids(store.saved_remote_rows()),
            ["B", "C"],
            "another machine's rows, and another app's on the same one, are their own"
        );
        assert!(store.saved_remote_rows().iter().all(|row| row.waiting_since.is_none()));
    }
}
