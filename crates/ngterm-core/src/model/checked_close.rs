//! A close that goes through only for the group its caller read (upstream's `closeSessionChecked`): the check and the
//! close are one step of the main loop, so no companion comes or goes between them.

use std::collections::HashSet;

use uuid::Uuid;

use super::session::Session;
use super::store::AppStore;

/// What a checked close removed (upstream's `CheckedSessionClose`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckedClose {
    /// The session, then its companions in stored workspace order.
    pub closed: Vec<Uuid>,
    /// The Open Recent entry the close wrote; `None` when it wrote none.
    pub recent: Option<Uuid>,
}

/// Why a checked close changed nothing (upstream's `CheckedSessionClose.Refusal`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckedCloseRefusal {
    NoSuchSession,
    /// The session or a companion is attached from another machine.
    Remote,
    /// The live companions are not the expected set.
    CompanionsChanged,
    /// A group member's id names another session of this window too, live or in a pending close.
    Ambiguous,
    /// A pending close holds a companion of the group, whose undo this close would end.
    ParkedCompanions,
}

impl AppStore {
    /// Closes session `id` and its companions for good when `expected` names exactly those companions. They are found by
    /// their parent link, since a partly reopened workspace can leave one away from its parent.
    ///
    /// # Errors
    ///
    /// The [`CheckedCloseRefusal`] naming why nothing changed.
    pub fn close_session_checked(
        &mut self,
        id: Uuid,
        expected: &HashSet<Uuid>,
    ) -> Result<CheckedClose, CheckedCloseRefusal> {
        let session = self.session(id).ok_or(CheckedCloseRefusal::NoSuchSession)?;
        let companions: Vec<&Session> = self
            .live_sessions()
            .filter(|session| session.parent_id() == Some(id))
            .collect();
        if session.remote_host().is_some() || companions.iter().any(|companion| companion.remote_host().is_some()) {
            return Err(CheckedCloseRefusal::Remote);
        }
        let companions: Vec<Uuid> = companions.into_iter().map(Session::id).collect();
        if companions.iter().copied().collect::<HashSet<_>>() != *expected {
            return Err(CheckedCloseRefusal::CompanionsChanged);
        }
        let closed: Vec<Uuid> = std::iter::once(id).chain(companions.iter().copied()).collect();
        let closing: HashSet<Uuid> = closed.iter().copied().collect();
        let live = self
            .live_sessions()
            .filter(|session| closing.contains(&session.id()))
            .count();
        if live != closing.len() || !self.pending_held_session_ids().is_disjoint(&closing) {
            return Err(CheckedCloseRefusal::Ambiguous);
        }
        if !self.parked_companions(&closed).is_empty() {
            return Err(CheckedCloseRefusal::ParkedCompanions);
        }
        let recent = self.close_group_recording(id, companions);
        Ok(CheckedClose { closed, recent })
    }

    fn live_sessions(&self) -> impl Iterator<Item = &Session> {
        self.workspaces.iter().flat_map(|workspace| workspace.sessions.iter())
    }
}
