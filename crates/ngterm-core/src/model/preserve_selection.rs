//! A change made from another machine that leaves alone what the person at this window looks at (upstream's
//! `AppStore.preservingSelection`).

use std::collections::HashSet;

use uuid::Uuid;

use super::recency::RecencyStack;
use super::store::{AppStore, FocusFilter};

/// What [`AppStore::preserving_selection`] puts back.
pub(crate) struct SelectionMark {
    selected: Option<Uuid>,
    sidebar: Vec<Uuid>,
    focus: FocusFilter,
    fresh: Option<Uuid>,
    recency: RecencyStack<Uuid>,
    restoring: bool,
}

impl AppStore {
    /// Runs `body` without moving the selected row, the sidebar selection, the fresh workspace or the recency; the
    /// focus filter keeps the marks `body` added (an undo or a Recent Closed reopen) but not a new workspace's reveal.
    /// When `body` removed the selected row, its reselection stands.
    pub fn preserving_selection<T>(&mut self, body: impl FnOnce(&mut Self) -> T) -> T {
        let mark = self.selection_mark();
        let result = body(self);
        self.restore_selection(mark);
        result
    }

    /// Marks the selection for [`AppStore::restore_selection`]; nothing until then reads as a selection.
    pub(crate) fn selection_mark(&mut self) -> SelectionMark {
        SelectionMark {
            selected: self.selected_session_id,
            sidebar: self.sidebar_selection_raw.clone(),
            focus: self.focus.clone(),
            fresh: self.fresh_workspace_id,
            recency: self.session_recency.clone(),
            restoring: std::mem::replace(&mut self.restoring_selection, true),
        }
    }

    /// Puts back what `mark` holds, as [`AppStore::preserving_selection`] says.
    pub(crate) fn restore_selection(&mut self, mark: SelectionMark) {
        self.restoring_selection = mark.restoring;
        if mark.selected.is_some_and(|id| self.session(id).is_none()) {
            return;
        }
        self.selected_session_id = mark.selected;
        let revealed = self.fresh_workspace_id.filter(|id| mark.fresh != Some(*id));
        let rows: HashSet<Uuid> = self.sessions().map(super::Session::id).collect();
        let workspaces: HashSet<Uuid> = self.workspaces.iter().map(super::Workspace::id).collect();
        self.sidebar_selection_raw = mark.sidebar.into_iter().filter(|id| rows.contains(id)).collect();
        // a workspace the body brought back (undo, Recent Closed) keeps its focus mark; only a new one's reveal goes
        let kept = std::mem::take(&mut self.focus.ids)
            .into_iter()
            .filter(|id| Some(*id) != revealed);
        self.focus.ids = mark
            .focus
            .ids
            .into_iter()
            .chain(kept)
            .filter(|id| workspaces.contains(id))
            .collect();
        self.focus.enabled = mark.focus.enabled && !self.focus.ids.is_empty();
        self.fresh_workspace_id = mark.fresh.filter(|id| workspaces.contains(id));
        self.session_recency = RecencyStack::new(
            mark.recency.limit(),
            mark.recency.items().iter().copied().filter(|id| rows.contains(id)),
        );
    }
}

#[cfg(test)]
mod tests {
    use crate::model::{AppStore, NewSession};

    /// A row and a workspace made from another machine move neither the selection nor the recency.
    #[test]
    fn a_change_from_another_machine_keeps_the_selection_and_drops_the_reveal() {
        let mut store = AppStore::new();
        let workspace = store.add_workspace("w");
        let first = store.add_session(workspace, NewSession::at_cwd("/tmp")).unwrap();
        store.select_session(Some(first));
        let (made, workspace_made) = store.preserving_selection(|store| {
            let other = store.add_workspace("made");
            (store.add_session(other, NewSession::at_cwd("/tmp")).unwrap(), other)
        });
        assert_eq!(store.selected_session_id(), Some(first));
        assert!(store.session(made).is_some());
        assert_eq!(store.session_recency().items().first(), Some(&first));
        assert!(!store.focus().ids().contains(&workspace_made));
    }

    /// The focus filter and the fresh workspace come back without the workspaces the change removed.
    #[test]
    fn the_focus_and_the_fresh_workspace_come_back_less_what_was_removed() {
        let mut store = AppStore::new();
        let workspace = store.add_workspace("w");
        let first = store.add_session(workspace, NewSession::at_cwd("/tmp")).unwrap();
        store.select_session(Some(first));
        let removed = store.add_workspace("removed");
        store.set_focus_membership(workspace, true);
        store.set_focus_membership(removed, true);
        store.set_focus_enabled(true);
        let fresh = store.add_workspace("fresh");
        store.preserving_selection(|store| {
            store.remove_workspace(removed);
            store.add_workspace("made");
        });
        assert_eq!(store.focus().ids().iter().copied().collect::<Vec<_>>(), {
            let mut kept = vec![workspace, fresh];
            kept.sort();
            kept
        });
        assert!(store.focus().enabled());
        assert_eq!(store.fresh_workspace_id, Some(fresh));
    }

    /// A workspace the change marked focused, as an undo or a Recent Closed reopen does, keeps its mark.
    #[test]
    fn a_focus_mark_the_change_made_stays() {
        let mut store = AppStore::new();
        let workspace = store.add_workspace("w");
        let back = store.add_workspace("back");
        store.set_focus_membership(workspace, true);
        store.set_focus_enabled(true);
        store.preserving_selection(|store| store.set_focus_membership(back, true));
        assert!(store.focus().ids().contains(&back));
        assert!(store.focus().ids().contains(&workspace));
        assert!(store.focus().enabled());
    }

    /// Closing the selected row from another machine keeps the reselection the close made.
    #[test]
    fn a_closed_selected_row_keeps_its_reselection() {
        let mut store = AppStore::new();
        let workspace = store.add_workspace("w");
        let first = store.add_session(workspace, NewSession::at_cwd("/tmp")).unwrap();
        let second = store.add_session(workspace, NewSession::at_cwd("/tmp")).unwrap();
        store.select_session(Some(second));
        store.preserving_selection(|store| store.close_session(second));
        assert_eq!(store.selected_session_id(), Some(first));
    }
}
