//! What a list of sessions shows: the apps' search over a machine's sessions and the companions a collapsed session
//! hides, on the machine's own list and on the attached list alike.
//!
//! - **Search:** every word of the query (case does not count) must be in one of the session's fields: its name, its
//!   working directory, its context or its agent's status. A companion that matches keeps its parent, and the parent's
//!   parent, on the list, so it never shows without its family.
//! - **Collapse:** a session with companions shows them until the user collapses it; then the companions under it, at
//!   any depth, leave the list and the session's row gives their count. A search match inside a collapsed family
//!   opens it while the search holds; the choice itself stays as it was.
//! - **The kept choice:** the apps keep the collapsed sessions across restarts. [`keep_collapsed`] says what they keep
//!   after a change: the newest [`KEPT_COLLAPSED`], so sessions ended long ago don't pile up.

#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};

/// The most collapsed sessions [`keep_collapsed`] keeps.
pub const KEPT_COLLAPSED: usize = 256;

/// A session as a list gives it to [`shown_sessions`]: the fields the search reads and the parent it hangs under.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ListedSession {
    pub id: String,
    /// The session the list shows it under; `None`, or one the list doesn't hold, for a session at the top.
    pub parent: Option<String>,
    pub name: String,
    pub cwd: String,
    pub context: Option<String>,
    /// The agent's status as the row shows it; `None` for an idle session.
    pub status: Option<String>,
}

/// A row [`shown_sessions`] keeps, in the list's order.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShownSession {
    pub id: String,
    /// How many sessions the list holds under it (its companions and theirs), shown or not.
    pub companions: u32,
    /// Its companions are hidden: the row gives their count and offers to show them.
    pub collapsed: bool,
    /// The row offers its collapse control: it has companions and no search match among them holds it open.
    pub collapsible: bool,
}

/// A session collapsed on one machine.
#[derive(Debug, Clone, PartialEq, Eq, Hash, uniffi::Record)]
pub struct CollapsedSession {
    pub machine_id: String,
    pub session_id: String,
}

/// The rows of `sessions` (a list on `machine_id`, each parent before its companions) that the list shows for `query`
/// with the `collapsed` sessions closed, in the list's order. A blank query shows every session.
#[uniffi::export]
#[must_use]
#[expect(
    clippy::needless_pass_by_value,
    reason = "UniFFI passes the foreign side's arguments owned"
)]
pub fn shown_sessions(
    machine_id: String,
    sessions: Vec<ListedSession>,
    query: String,
    collapsed: Vec<CollapsedSession>,
) -> Vec<ShownSession> {
    let closed: HashSet<&str> = collapsed
        .iter()
        .filter(|kept| kept.machine_id == machine_id)
        .map(|kept| kept.session_id.as_str())
        .collect();
    shown(&sessions, &query, &closed)
}

/// What the app keeps after `session` was collapsed (`collapsed`) or opened again: `kept` without it, then with it
/// last when collapsed, cut to the newest [`KEPT_COLLAPSED`].
#[uniffi::export]
#[must_use]
pub fn keep_collapsed(
    mut kept: Vec<CollapsedSession>,
    session: CollapsedSession,
    collapsed: bool,
) -> Vec<CollapsedSession> {
    kept.retain(|other| *other != session);
    if collapsed {
        kept.push(session);
    }
    let over = kept.len().saturating_sub(KEPT_COLLAPSED);
    kept.drain(..over);
    kept
}

fn shown(sessions: &[ListedSession], query: &str, closed: &HashSet<&str>) -> Vec<ShownSession> {
    let tree = Tree::of(sessions);
    let terms: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    let searching = !terms.is_empty();
    let matched: Vec<bool> = sessions.iter().map(|session| matches(session, &terms)).collect();
    let mut companions = vec![0_u32; sessions.len()];
    let mut holds_match = vec![false; sessions.len()];
    for (index, &is_match) in matched.iter().enumerate() {
        for ancestor in tree.ancestors(index) {
            companions[ancestor] = companions[ancestor].saturating_add(1);
            holds_match[ancestor] |= is_match;
        }
    }
    let held_open = |index: usize| searching && holds_match[index];
    let closed_at =
        |index: usize| companions[index] > 0 && closed.contains(sessions[index].id.as_str()) && !held_open(index);
    (0..sessions.len())
        .filter(|&index| matched[index] || holds_match[index])
        .filter(|&index| !tree.ancestors(index).any(closed_at))
        .map(|index| ShownSession {
            id: sessions[index].id.clone(),
            companions: companions[index],
            collapsed: closed_at(index),
            collapsible: companions[index] > 0 && !held_open(index),
        })
        .collect()
}

fn matches(session: &ListedSession, terms: &[String]) -> bool {
    let fields: Vec<String> = [
        Some(session.name.as_str()),
        Some(session.cwd.as_str()),
        session.context.as_deref(),
        session.status.as_deref(),
    ]
    .into_iter()
    .flatten()
    .map(str::to_lowercase)
    .collect();
    terms
        .iter()
        .all(|term| fields.iter().any(|field| field.contains(term.as_str())))
}

/// Each session's parent in the list, by index.
struct Tree {
    parents: Vec<Option<usize>>,
}

impl Tree {
    fn of(sessions: &[ListedSession]) -> Self {
        let mut index: HashMap<&str, usize> = HashMap::new();
        for (at, session) in sessions.iter().enumerate() {
            index.entry(session.id.as_str()).or_insert(at);
        }
        let named: Vec<Option<usize>> = sessions
            .iter()
            .enumerate()
            .map(|(at, session)| {
                let parent = *index.get(session.parent.as_deref()?)?;
                (parent != at).then_some(parent)
            })
            .collect();
        // a loop of parents has no head: its sessions stand at the top, as the apps' families place them
        let parents = (0..sessions.len())
            .map(|at| if Self::loops(&named, at) { None } else { named[at] })
            .collect();
        Self { parents }
    }

    fn loops(parents: &[Option<usize>], start: usize) -> bool {
        let mut seen = HashSet::new();
        let mut at = parents[start];
        while let Some(parent) = at {
            if parent == start {
                return true;
            }
            if !seen.insert(parent) {
                return false;
            }
            at = parents[parent];
        }
        false
    }

    fn ancestors(&self, index: usize) -> impl Iterator<Item = usize> + '_ {
        std::iter::successors(self.parents[index], |&at| self.parents[at])
    }
}
