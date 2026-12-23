//! The sessions the person at a window visited, for Back and Forward (upstream's `NavigationHistory.swift` and
//! `AppStore+NavigationHistory.swift`). A selection does not record itself: the core records the ones a person makes
//! ([`crate::Core::visiting`]), so one made over the control socket, by a restore or by a close leaves the history alone.
//! In memory only.

use std::collections::HashSet;

use uuid::Uuid;

use super::navigation::SessionNavigation;
use super::session::AgentIndicator;
use super::store::AppStore;

/// How many visits a window keeps.
pub const NAVIGATION_HISTORY_LIMIT: usize = 50;

/// A browser-style list of visits with a cursor in it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct NavigationHistory {
    entries: Vec<Uuid>,
    /// How many entries end at the cursor, its own included; the rest are ahead of it.
    visited: usize,
}

impl NavigationHistory {
    /// Records a move from `origin` to `reached`, which drops what was ahead. The first selection of a window has no
    /// origin and records nothing.
    pub(crate) fn record(&mut self, reached: Uuid, origin: Option<Uuid>) {
        let Some(origin) = origin.filter(|origin| *origin != reached) else {
            return;
        };
        self.entries.truncate(self.visited);
        if self.entries.last() != Some(&origin) {
            self.entries.push(origin);
        }
        self.entries.push(reached);
        let excess = self.entries.len().saturating_sub(NAVIGATION_HISTORY_LIMIT);
        self.entries.drain(..excess);
        self.visited = self.entries.len();
    }

    /// The place of the nearest entry behind the cursor, or ahead of it with `forward`, that is in `valid` and is not
    /// `current`.
    fn target(&self, forward: bool, current: Option<Uuid>, valid: &HashSet<Uuid>) -> Option<usize> {
        let lands = |place: &usize| {
            let id = self.entries[*place];
            Some(id) != current && valid.contains(&id)
        };
        if forward {
            (self.visited..self.entries.len()).find(lands)
        } else {
            (0..self.visited).rev().find(lands)
        }
    }

    /// Drops the entries of `ids`, the cursor staying on the nearest entry left behind it.
    pub(crate) fn remove(&mut self, ids: &[Uuid]) {
        self.visited = self.entries[..self.visited]
            .iter()
            .filter(|id| !ids.contains(id))
            .count();
        self.entries.retain(|id| !ids.contains(id));
    }

    #[cfg(test)]
    pub(crate) fn entries(&self) -> &[Uuid] {
        &self.entries
    }
}

impl AppStore {
    /// Whether `session.go --to back` (`forward`) has a visible session to go to.
    #[must_use]
    pub fn can_navigate_history(&self, forward: bool) -> bool {
        self.history_target(forward).is_some()
    }

    /// Selects the nearest visible session behind or ahead in the history and moves the cursor there. `None` with
    /// nowhere to go, else what [`AppStore::select_session`] returns.
    pub(crate) fn navigate_history(&mut self, forward: bool) -> Option<AgentIndicator> {
        let place = self.history_target(forward)?;
        self.navigation_history.visited = place + 1;
        self.select_session(Some(self.navigation_history.entries[place]))
    }

    /// Records that the person at this window went from `origin` to `reached`.
    pub(crate) fn record_visit(&mut self, origin: Option<Uuid>, reached: Uuid) {
        self.navigation_history.record(reached, origin);
    }

    /// The refusal of a history step with nowhere to go.
    pub(crate) fn history_error(&self, direction: SessionNavigation) -> Option<String> {
        let (forward, name) = match direction {
            SessionNavigation::Back => (false, "back"),
            SessionNavigation::Forward => (true, "forward"),
            _ => return None,
        };
        (!self.can_navigate_history(forward)).then(|| format!("no session to go {name} to"))
    }

    fn history_target(&self, forward: bool) -> Option<usize> {
        let valid = self.navigable_session_ids().into_iter().collect();
        self.navigation_history
            .target(forward, self.selected_session_id, &valid)
    }
}

#[cfg(test)]
mod tests;
