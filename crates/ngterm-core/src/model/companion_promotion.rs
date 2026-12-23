//! A companion made a top-level session again (upstream's `AppStore+CompanionPromotion.swift`): the one move that
//! clears a parent and keeps the session itself, and so its live terminals.

use uuid::Uuid;

use super::store::AppStore;
use crate::remote::catalog::operation::{RemoteOperation, RemoteSessionPlacement};

/// Where a companion made a top-level session lands (upstream's `CompanionPromotion`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompanionPromotion {
    /// Right after the group the companion leaves.
    AfterOwnGroup,
    /// Before the `slot`th top-level session of the workspace; `None` or past the end appends.
    Workspace(Uuid, Option<usize>),
    /// Before or after (`true`) the whole group of the anchor session, its parent's included.
    Beside(Uuid, bool),
}

/// Why a companion did not become a top-level session (upstream's `CompanionPromotionRefusal`); [`Self::message`] is
/// the text callers show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompanionPromotionRefusal {
    NoSuchSession,
    NotCompanion,
    NoSuchWorkspace,
    OwnAnchor,
}

impl CompanionPromotionRefusal {
    #[must_use]
    pub const fn message(self) -> &'static str {
        match self {
            Self::NoSuchSession => "no such session",
            Self::NotCompanion => "not a companion",
            Self::NoSuchWorkspace => "no such workspace",
            Self::OwnAnchor => "a session cannot be placed beside itself",
        }
    }
}

impl AppStore {
    /// Whether [`AppStore::promote_companion`] accepts this placement, without moving (upstream's
    /// `canPromoteCompanion`).
    ///
    /// # Errors
    ///
    /// The refusal [`AppStore::promote_companion`] would answer.
    pub fn can_promote_companion(
        &self,
        id: Uuid,
        placement: CompanionPromotion,
    ) -> Result<(), CompanionPromotionRefusal> {
        self.promotion_target(id, placement).map(|_| ())
    }

    /// Makes companion `id` a top-level session at `placement`, keeping the same session so its terminals survive
    /// (upstream's `promoteCompanion`).
    ///
    /// # Errors
    ///
    /// Why the companion stayed a companion, with nothing changed.
    pub fn promote_companion(
        &mut self,
        id: Uuid,
        placement: CompanionPromotion,
    ) -> Result<(), CompanionPromotionRefusal> {
        let (workspace, anchor) = self.promotion_target(id, placement)?;
        self.session_mut(id)
            .ok_or(CompanionPromotionRefusal::NoSuchSession)?
            .companion
            .parent = None;
        self.relocate_regrouped(&[id], workspace, anchor, true);
        self.note_remote_row_promoted(id);
        Ok(())
    }

    /// Records row `id` as made top-level when it is attached from another machine (upstream's `onRemoteRowPromoted`),
    /// so the core starts following what it now heads.
    pub(crate) fn note_remote_row_promoted(&mut self, id: Uuid) {
        if self.session(id).is_some_and(|row| row.remote_host().is_some()) {
            self.promoted_remote_rows.push(id);
        }
    }

    /// Takes the rows attached from another machine that became top-level since the last take, in order.
    pub fn take_promoted_remote_rows(&mut self) -> Vec<Uuid> {
        std::mem::take(&mut self.promoted_remote_rows)
    }

    /// Where each companion of a batch goes so that they land in order before the `slot`th top-level session of
    /// `workspace` (upstream's `promotionAnchor`): beside that session, since a raw slot puts each one ahead of the one
    /// promoted before it. `None` or past the end appends.
    #[must_use]
    pub fn promotion_anchor(&self, workspace: Uuid, slot: Option<usize>) -> CompanionPromotion {
        let anchor = slot.and_then(|slot| {
            let index = self.workspace_index(workspace)?;
            self.top_level_ids_in(index).get(slot).copied()
        });
        anchor.map_or(CompanionPromotion::Workspace(workspace, None), |anchor| {
            CompanionPromotion::Beside(anchor, false)
        })
    }

    /// `placement` as the anchor an owner elsewhere places a companion by, `None` for
    /// [`CompanionPromotion::AfterOwnGroup`] (upstream's `promotionPlacement`): a workspace slot names the top-level
    /// session it lands before, since the owner's workspace can hold rows this store does not show.
    #[must_use]
    pub fn promotion_placement(&self, placement: CompanionPromotion) -> Option<RemoteSessionPlacement> {
        match placement {
            CompanionPromotion::AfterOwnGroup => None,
            CompanionPromotion::Workspace(workspace, slot) => {
                let roots = self
                    .workspace_index(workspace)
                    .map(|index| self.top_level_ids_in(index))
                    .unwrap_or_default();
                Some(RemoteOperation::promotion_placement(workspace, slot, &roots))
            }
            CompanionPromotion::Beside(anchor, true) => Some(RemoteSessionPlacement::After(anchor)),
            CompanionPromotion::Beside(anchor, false) => Some(RemoteSessionPlacement::Before(anchor)),
        }
    }

    /// The workspace index a promotion lands in and the top-level session it lands before, `None` appending.
    fn promotion_target(
        &self,
        id: Uuid,
        placement: CompanionPromotion,
    ) -> Result<(usize, Option<Uuid>), CompanionPromotionRefusal> {
        let source = self.location(id).ok_or(CompanionPromotionRefusal::NoSuchSession)?;
        let parent = self.workspaces[source.workspace].sessions[source.session]
            .companion
            .parent
            .ok_or(CompanionPromotionRefusal::NotCompanion)?;
        match placement {
            CompanionPromotion::AfterOwnGroup => Ok((source.workspace, self.top_level_after(parent, source.workspace))),
            CompanionPromotion::Workspace(workspace, slot) => {
                let index = self
                    .workspace_index(workspace)
                    .ok_or(CompanionPromotionRefusal::NoSuchWorkspace)?;
                let anchor = slot.and_then(|slot| self.top_level_ids_in(index).get(slot).copied());
                Ok((index, anchor))
            }
            CompanionPromotion::Beside(anchor, after) => {
                if anchor == id {
                    return Err(CompanionPromotionRefusal::OwnAnchor);
                }
                let root = self
                    .session(anchor)
                    .ok_or(CompanionPromotionRefusal::NoSuchSession)?
                    .companion
                    .parent
                    .unwrap_or(anchor);
                let at = self.location(root).ok_or(CompanionPromotionRefusal::NoSuchSession)?;
                let before = if after {
                    self.top_level_after(root, at.workspace)
                } else {
                    Some(root)
                };
                Ok((at.workspace, before))
            }
        }
    }

    fn top_level_ids_in(&self, workspace: usize) -> Vec<Uuid> {
        self.workspaces[workspace]
            .sessions
            .iter()
            .filter(|session| session.companion.parent.is_none())
            .map(super::Session::id)
            .collect()
    }

    /// The top-level session after `root`'s group in the workspace at `workspace`, `None` when that group is last.
    fn top_level_after(&self, root: Uuid, workspace: usize) -> Option<Uuid> {
        let roots = self.top_level_ids_in(workspace);
        let position = roots.iter().position(|id| *id == root)?;
        roots.get(position + 1).copied()
    }
}
