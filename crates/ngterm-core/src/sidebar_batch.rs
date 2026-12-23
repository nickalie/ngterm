//! A sidebar drop of several rows that nests or promotes them (upstream's `AppActions.moveCompanions` and
//! `promoteCompanions`): one step per row, in order. A row attached from another machine moves on its origin first, and
//! the next step waits for that reply; the first refusal stops the rest, and the steps done before it stay.

use std::collections::VecDeque;

use uuid::Uuid;

use crate::Core;
use crate::model::CompanionPromotion;
use crate::sidebar_actions::{MOVE_ACTION, PROMOTE_ACTION, SidebarAction};

#[derive(Debug, Clone, Copy)]
enum Change {
    Nest { parent: Uuid, slot: usize },
    Promote(CompanionPromotion),
}

/// The steps of one drop in window `window` that did not run yet.
#[derive(Debug)]
pub(crate) struct SidebarBatch {
    window: Uuid,
    steps: VecDeque<(Uuid, Change)>,
}

impl Core {
    /// Performs a drop that nests or promotes its rows in local window `window`; false for any other action.
    pub(crate) fn regroup_from_sidebar(&mut self, window: Uuid, drop: SidebarAction) -> bool {
        match drop {
            SidebarAction::NestSessions { sessions, parent } => self.nest_sessions(window, &sessions, parent),
            SidebarAction::PromoteCompanions {
                sessions,
                workspace,
                slot,
            } => self.promote_companions(window, &sessions, workspace, slot),
            _ => false,
        }
    }

    /// Makes `sessions` the first companions of `parent`, in order; nothing moves unless the window takes every one.
    fn nest_sessions(&mut self, window: Uuid, sessions: &[Uuid], parent: Uuid) -> bool {
        let Some(store) = self.library().store(window).filter(|_| !sessions.is_empty()) else {
            return false;
        };
        if let Err(refusal) = sessions
            .iter()
            .try_for_each(|session| store.can_move_companion(*session, parent))
        {
            self.action_failed(MOVE_ACTION, window, sessions.first().copied(), refusal.message());
            return true;
        }
        let steps = sessions
            .iter()
            .zip(store.nest_slots(sessions))
            .map(|(session, slot)| (*session, Change::Nest { parent, slot }))
            .collect();
        self.run_sidebar_batch(SidebarBatch { window, steps });
        true
    }

    /// Makes companions `sessions` top-level sessions of `workspace`, in order, before its `slot`th top-level session or
    /// last; nothing moves unless the window takes every one.
    fn promote_companions(&mut self, window: Uuid, sessions: &[Uuid], workspace: Uuid, slot: Option<usize>) -> bool {
        let Some(store) = self.library().store(window).filter(|_| !sessions.is_empty()) else {
            return false;
        };
        let promotion = store.promotion_anchor(workspace, slot);
        if let Err(refusal) = sessions
            .iter()
            .try_for_each(|session| store.can_promote_companion(*session, promotion))
        {
            self.action_failed(PROMOTE_ACTION, window, sessions.first().copied(), refusal.message());
            return true;
        }
        let steps = sessions
            .iter()
            .map(|session| (*session, Change::Promote(promotion)))
            .collect();
        self.run_sidebar_batch(SidebarBatch { window, steps });
        true
    }

    /// Runs `batch` up to the first step an origin has to answer, which takes the rest along and runs it after its
    /// reply.
    pub(crate) fn run_sidebar_batch(&mut self, mut batch: SidebarBatch) {
        let window = batch.window;
        while let Some((session, change)) = batch.steps.pop_front() {
            let request = match change {
                Change::Nest { parent, slot } => Self::companion_move_request(window, session, parent, Some(slot)),
                Change::Promote(promotion) => {
                    let Some(store) = self.library().store(window) else {
                        return;
                    };
                    Self::companion_promote_request(store, window, session, promotion)
                }
            };
            batch = match self.forward_attached_step(&request, batch) {
                Ok(()) => return,
                Err(rest) => rest,
            };
            let done = match change {
                Change::Nest { parent, slot } => self.move_companion_here(window, session, parent, Some(slot)),
                Change::Promote(promotion) => self.promote_companion_here(window, session, promotion),
            };
            if !done {
                return;
            }
        }
    }
}
