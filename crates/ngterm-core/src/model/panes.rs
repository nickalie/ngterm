//! The split and scratch panes' mutations (upstream's `AppStore+Panes.swift`): showing, hiding, resizing, swapping
//! and closing the split, promoting a split survivor when the primary pane's shell exits (or respawning a parent's, see
//! `companions.rs`), and the scratch terminal.
//!
//! A pane's status tag and search owner are roles here, not surface identities as upstream keeps them, so the paths
//! that move a terminal to another role (swap, promotion) re-tag them along with it.

use std::time::Instant;

use ngterm_proto::EventKind;
use uuid::Uuid;

use super::command_marks::CommandMarks;
use super::companions::{PrimaryPaneExit, SessionContent};
use super::outbox::EventPayload;
use super::overlay::OverlayPane;
use super::pane::{PaneLaunch, PaneRestore, SplitAxis, SplitLayout, StatusPane, clamp_split_ratio};
use super::progress::ProgressClearReason;
use super::session::{AgentIndicator, AgentStatus, Session};
use super::store::AppStore;
use super::workspace::Workspace;
use crate::live::probe::{DaemonProbe, DaemonProbes};
use crate::zoom::ZoomSurface;

/// Why [`AppStore::swap_panes`] could not exchange a session's panes (upstream's `SwapRefusal`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwapRefusal {
    /// The session is gone.
    NoSession,
    /// The session has no split pane.
    NoSplit,
    /// A pane's terminal has not been created yet.
    SlotNotRealized,
}

impl AppStore {
    /// Toggles the one-level split. With no axis this hides a shown split and shows a hidden or absent one, keeping
    /// the axis; with an axis, the same shown axis hides, another shown axis transposes, and a hidden or absent split
    /// shows in that arrangement (upstream's `toggleSplit`).
    pub fn toggle_split(&mut self, id: Uuid, axis: Option<SplitAxis>) {
        let Some(session) = self.session_mut(id) else { return };
        let show = match axis {
            Some(axis) => {
                let show = !session.split.shown || session.split.axis != axis;
                if show {
                    session.split.axis = axis;
                }
                show
            }
            None => !session.split.shown,
        };
        self.apply_split_visibility(id, show);
    }

    /// Shows or hides the split idempotently, taking `axis` when showing; hiding keeps the axis (upstream's
    /// `setSplitVisibility`).
    pub fn set_split_visibility(&mut self, id: Uuid, shown: bool, axis: Option<SplitAxis>) {
        let Some(session) = self.session_mut(id) else { return };
        if shown && let Some(axis) = axis {
            session.split.axis = axis;
        }
        self.apply_split_visibility(id, shown);
    }

    /// A new split mints the right pane's identity and focuses it; re-showing a hidden one keeps the pane focused
    /// before the hide, and hiding keeps the split's existence and focus, so the focused pane shows maximized.
    fn apply_split_visibility(&mut self, id: Uuid, shown: bool) {
        let Some(session) = self.session_mut(id) else { return };
        let was_shown = session.split.shown;
        session.split.shown = shown;
        if shown && !session.split.exists {
            session.split.exists = true;
            session.split_shell_profile.clone_from(&session.shell_profile);
            let identity = Uuid::new_v4();
            session.split_pane_identity = Some(identity);
            session.starting_pane = Some(identity);
            session.split.focused = true;
        }
        // hiding the split un-renders a pane, so an overlay opened on it that never came up would sit forever: upstream
        // drops it here; the store cannot see the zoom that may host it, so `Core::commit` drops it, sparing that zoom
        if was_shown != shown {
            self.emit_pane_visibility(EventKind::PaneSplit, id, shown);
        }
        self.save();
    }

    /// Opens session `id`'s split slot for a pane its origin added, shown or hidden as the origin has it, without
    /// moving focus: the change came from that machine. The slot's new pane identity; `None` with a split already.
    pub(crate) fn add_origin_split_slot(&mut self, id: Uuid, axis: SplitAxis, shown: bool) -> Option<Uuid> {
        let session = self.session_mut(id).filter(|session| !session.split.exists)?;
        let pane = Uuid::new_v4();
        session.split.exists = true;
        session.split.shown = shown;
        session.split.axis = axis;
        session.split_shell_profile.clone_from(&session.shell_profile);
        session.split_pane_identity = Some(pane);
        if shown {
            self.emit_pane_visibility(EventKind::PaneSplit, id, true);
        }
        self.schedule_tree_changed();
        self.save();
        Some(pane)
    }

    /// Sets the split divider's primary-pane fraction, clamped, and saves; the applied fraction, `None` for an
    /// unknown session (upstream's `applySplitRatio`).
    pub fn apply_split_ratio(&mut self, ratio: f64, id: Uuid) -> Option<f64> {
        let session = self.session_mut(id)?;
        let applied = clamp_split_ratio(ratio);
        session.split.ratio = Some(applied);
        self.save();
        Some(applied)
    }

    /// Moves focus between the panes of a split, hidden included: a hidden split then shows the chosen pane maximized
    /// (upstream's `setSplitFocus`). False without a split.
    pub fn set_split_focus(&mut self, id: Uuid, to_split: bool) -> bool {
        match self.session_mut(id) {
            Some(session) if session.split.exists => {
                session.split.focused = to_split;
                true
            }
            _ => false,
        }
    }

    /// A pane's terminal took keyboard focus because the user moved it there (a click): with both panes laid out the
    /// focused pane follows it. A report about a pane the layout does not show is stale (focus the frontend moved
    /// while panes came and went) and changes nothing, so a hidden split keeps its chosen pane. Whether it changed.
    pub fn note_pane_focus(&mut self, id: Uuid, pane: StatusPane) -> bool {
        let Some(session) = self.session_mut(id) else {
            return false;
        };
        let to_split = match pane {
            StatusPane::Left => false,
            StatusPane::Right => true,
            StatusPane::Scratch => return false,
        };
        if !session.split.exists || !session.split.shown || session.scratch_active || session.split.focused == to_split
        {
            return false;
        }
        session.split.focused = to_split;
        true
    }

    /// Exchanges the two panes' terminals and everything each pane owns; the layout (axis, ratio, shown) stays and
    /// focus follows the terminal (upstream's `swapPanes`).
    ///
    /// # Errors
    ///
    /// The refusal, with nothing changed.
    pub fn swap_panes(&mut self, id: Uuid) -> Result<(), SwapRefusal> {
        let session = self.session_mut(id).ok_or(SwapRefusal::NoSession)?;
        if !session.split.exists {
            return Err(SwapRefusal::NoSplit);
        }
        if !session.surface.is_present() || !session.split_surface.is_present() {
            return Err(SwapRefusal::SlotNotRealized);
        }
        let moves_overlay = holds_pane_overlay(session);
        swap_pane_fields(session);
        if moves_overlay {
            self.schedule_tree_changed();
        }
        self.save();
        Ok(())
    }

    /// Exchanges session `id`'s two panes whether or not their terminals started (upstream's
    /// `swapPanes(allowingUnrealized:)`): a remote window follows a swap its server already made.
    pub(super) fn swap_panes_unrealized(&mut self, id: Uuid) {
        let Some(session) = self.session_mut(id).filter(|session| session.split.exists) else {
            return;
        };
        let moves_overlay = holds_pane_overlay(session);
        swap_pane_fields(session);
        if moves_overlay {
            self.schedule_tree_changed();
        }
        self.save();
    }

    /// Closes the split pane: hides it and tears its terminal down, dropping everything it owned, so a later split
    /// starts a fresh shell at an even ratio (upstream's `closeSplit`).
    pub fn close_split(&mut self, id: Uuid) {
        let Some(was_shown) = self.discard_split_pane(id) else {
            return;
        };
        if was_shown {
            self.emit_pane_visibility(EventKind::PaneSplit, id, false);
        }
        self.save();
    }

    /// Drops session `id`'s split pane with everything it owned: its terminal, overlay, HUD, ask, status, layout and
    /// restore state, its local live-session daemon finalized. Whether the split was shown; `None` for an unknown
    /// session. Neither emits nor saves.
    fn discard_split_pane(&mut self, id: Uuid) -> Option<bool> {
        let split_identity = self.session(id).and_then(|session| session.split_pane_identity);
        let local = self.session(id).is_some_and(|session| session.remote_host().is_none());
        // a local split's mail goes with its daemon at the commit, unless another window still holds the pane
        if !local || split_identity.is_none() {
            self.dispose_pane_mailbox(id, StatusPane::Right);
        }
        self.close_hud_owned_by(id, split_identity);
        self.cancel_ask_owned_by(id, split_identity);
        self.drop_remote_overlay(id, OverlayPane::Right);
        self.clear_progress(id, ZoomSurface::Split, ProgressClearReason::Closed);
        self.clear_progress(id, ZoomSurface::OverlayRight, ProgressClearReason::Closed);
        let session = self.session_mut(id)?;
        let was_shown = session.split.shown;
        // the split pane is gone for good, and its live-session daemon with it; a remote split's daemon is another
        // machine's
        let finalized = split_identity.filter(|_| local);
        session.split = SplitLayout::default();
        session.split_surface.teardown();
        // the right pane is gone: its overlay has nothing left to cover and nobody left to read its status
        let drops_overlay = session.pane_overlay(OverlayPane::Right).is_some();
        session.pane_overlays.teardown(OverlayPane::Right);
        session.split_cwd = None;
        session.split_title = None;
        session.initial_split_cwd = None;
        // the override's text file is named by the identity dropped next
        let removal = session.pane_text_removal(StatusPane::Right);
        session.pane_backgrounds.right = None;
        session.split_pane_identity = None;
        session.split_restore = PaneRestore::default();
        session.split_launch = PaneLaunch::default();
        session.split_shell_profile = None;
        session.search.clear();
        self.outbox.removed_watermarks.extend(removal);
        self.outbox.finalized_panes.extend(finalized);
        self.clear_pane_status(id, StatusPane::Right);
        if drops_overlay {
            self.schedule_tree_changed();
        }
        Some(was_shown)
    }

    /// The primary pane's shell exited, now: a split survivor moves into the primary slot with its cwd, title, creation
    /// command and restore state, and the session lives on as one pane; without one a parent with companions respawns
    /// ([`AppStore::respawns_on_last_pane_exit`]) and any other session closes (upstream's `closePrimaryPane`).
    pub fn close_primary_pane(&mut self, id: Uuid) -> PrimaryPaneExit {
        self.close_primary_pane_at(id, Instant::now())
    }

    /// [`AppStore::close_primary_pane`] at `now`.
    pub fn close_primary_pane_at(&mut self, id: Uuid, now: Instant) -> PrimaryPaneExit {
        self.close_primary_pane_probed(id, now, &DaemonProbes::new(None))
    }

    /// [`AppStore::close_primary_pane_at`] where a split hidden since a Live launch, which has no terminal, survives
    /// when `probes` answer for its live session and do not find it gone; with no answer (no Live launch) it closes.
    pub(crate) fn close_primary_pane_probed(
        &mut self,
        id: Uuid,
        now: Instant,
        probes: &DaemonProbes,
    ) -> PrimaryPaneExit {
        let has_survivor = self
            .session(id)
            .is_some_and(|session| session.split_surface.is_present() || hidden_split_runs(session, probes));
        if !has_survivor {
            if self.respawns_on_last_pane_exit(id, now) {
                self.respawn_primary_pane(id, now);
                return PrimaryPaneExit::Respawned;
            }
            self.close_last_pane_row(id);
            return PrimaryPaneExit::Closed;
        }
        self.promote_split(id)
    }

    /// Moves session `id`'s split pane into the primary slot, its terminal started or not, dropping the primary's
    /// (upstream's `promoteSplit`): what a primary exit with a split survivor does, and what a remote window does when
    /// its server killed the primary.
    pub(super) fn promote_split(&mut self, id: Uuid) -> PrimaryPaneExit {
        self.dispose_pane_mailbox(id, StatusPane::Left);
        let primary_identity = self.session(id).map(|session| session.pane_identity);
        self.close_hud_owned_by(id, primary_identity);
        self.cancel_ask_owned_by(id, primary_identity);
        // a torn-down left overlay and a right one changing role both move the tree's pane slots
        let moves_overlay = self.session(id).is_some_and(holds_pane_overlay);
        self.drop_remote_overlay(id, OverlayPane::Left);
        self.clear_progress(id, ZoomSurface::Primary, ProgressClearReason::Closed);
        self.clear_progress(id, ZoomSurface::OverlayLeft, ProgressClearReason::Closed);
        let Some(session) = self.session_mut(id) else {
            return PrimaryPaneExit::Closed;
        };
        let was_shown = session.split.shown;
        // the exiting primary's override goes with it; the survivor's moves left, its file named by the same identity
        let removal = session.pane_text_removal(StatusPane::Left);
        promote_split_survivor(session);
        session.remote_overlays.promote_right();
        self.outbox.removed_watermarks.extend(removal);
        if moves_overlay {
            self.schedule_tree_changed();
        }
        self.retag_promoted_indicator(id);
        if was_shown {
            self.emit_pane_visibility(EventKind::PaneSplit, id, false);
        }
        self.save();
        PrimaryPaneExit::Promoted
    }

    /// Closes session `id`'s HUD when it is scoped to the pane `identity` names, before that identity goes or moves
    /// (upstream's `hudPaneIdentity == ... { closeHud }`): an unresolved identity would read as a session-wide HUD.
    fn close_hud_owned_by(&mut self, id: Uuid, identity: Option<Uuid>) {
        let owned = identity.is_some_and(|identity| {
            self.session(id)
                .and_then(|session| session.overlay.hud.as_ref())
                .is_some_and(|hud| hud.pane_identity == Some(identity))
        });
        if owned {
            self.close_hud(id);
        }
    }

    /// The split pane's shell exited, now: a live two-pane split collapses to the primary; otherwise this was the
    /// session's last pane (a split pane whose primary slot is empty) and the session respawns or closes as
    /// [`AppStore::close_primary_pane`] says (upstream's `closeSplitPane`).
    pub fn close_split_pane(&mut self, id: Uuid) {
        self.close_split_pane_at(id, Instant::now());
    }

    /// [`AppStore::close_split_pane`] at `now`.
    pub fn close_split_pane_at(&mut self, id: Uuid, now: Instant) {
        let two_panes = self
            .session(id)
            .is_some_and(|session| session.surface.is_present() && session.split_surface.is_present());
        if two_panes {
            self.close_split(id);
        } else if self.respawns_on_last_pane_exit(id, now) {
            self.respawn_primary_pane(id, now);
        } else {
            self.close_last_pane_row(id);
        }
    }

    /// Closes a row whose last pane went (upstream's `closeLastPaneRow`): a row its origin ended closes alone, its
    /// companions moving to the top level, as each has its own origin session and ends on its own.
    fn close_last_pane_row(&mut self, id: Uuid) {
        let origin_ended = self
            .session(id)
            .and_then(Session::remote_presentation)
            .is_some_and(|state| state.origin_ended);
        if origin_ended {
            self.close_session_alone(id);
        } else {
            self.close_session(id);
        }
    }

    /// Restarts session `id`'s primary pane as a plain login shell in its last cwd (upstream's `respawnPrimaryPane`):
    /// the exited terminals go, a split with them, and the pane's creation command, hold, captured foreground, armed
    /// restore overrides, title, left overlay and the HUD and ask on it are cleared, so an exited `--command` parent
    /// never reruns its command. The pane keeps its identity; the moved [`Session::primary_respawns`] tells the
    /// frontend to mount a fresh terminal in the empty primary slot.
    fn respawn_primary_pane(&mut self, id: Uuid, now: Instant) {
        self.clear_pane_progress(id, ProgressClearReason::Exited);
        self.dispose_pane_mailbox(id, StatusPane::Left);
        let identity = self.session(id).map(|session| session.pane_identity);
        self.close_hud_owned_by(id, identity);
        self.cancel_ask_owned_by(id, identity);
        let has_split = self
            .session(id)
            .is_some_and(|session| session.split.exists || session.split_pane_identity.is_some());
        if has_split {
            let _ = self.discard_split_pane(id);
        }
        self.drop_remote_overlay(id, OverlayPane::Left);
        self.clear_progress(id, ZoomSurface::OverlayLeft, ProgressClearReason::Closed);
        let Some(session) = self.session_mut(id) else { return };
        session.respawn.last_at = Some(now);
        session.surface.teardown();
        session.pane_overlays.teardown(OverlayPane::Left);
        if session.search.owner != Some(StatusPane::Scratch) {
            session.search.clear();
        }
        session.restart_from_current_cwd();
        session.launch = PaneLaunch::default();
        session.restore.set_foreground(None);
        session.clear_pending_restore_overrides();
        session.osc_title = None;
        session.respawn.count = session.respawn.count.wrapping_add(1);
        session.pane_activity.end(StatusPane::Left);
        session.pane_activity.end(StatusPane::Right);
        let indicator = &session.agent_indicator;
        if indicator.status != AgentStatus::Idle && indicator.status_pane != Some(StatusPane::Scratch) {
            self.show_remaining_activity(id);
        }
        self.schedule_tree_changed();
        self.save();
    }

    /// Keeps session `id`, whose last pane's live session was lost, as ended rather than closing it (upstream's
    /// `markSessionEnded`): its pane terminals go, and the row stays, listing no pane, until `session.close` removes
    /// it. Its main and split mail go with them; the scratch keeps running, and its mail. False when it is gone or
    /// ended already.
    pub fn mark_session_ended(&mut self, id: Uuid) -> bool {
        if self.session(id).is_none_or(|session| session.ended) {
            return false;
        }
        self.dispose_pane_mailbox(id, StatusPane::Left);
        self.dispose_pane_mailbox(id, StatusPane::Right);
        self.clear_pane_progress(id, ProgressClearReason::Exited);
        let Some(session) = self.session_mut(id) else {
            return false;
        };
        session.ended = true;
        session.surface.teardown();
        session.split_surface.teardown();
        self.schedule_tree_changed();
        self.save();
        true
    }

    /// Shows or hides the scratch terminal; its terminal stays alive while hidden. `emit` false is for a respawn whose
    /// shown state ends where it started (upstream's `toggleScratch`). Not persisted.
    pub fn toggle_scratch(&mut self, id: Uuid, emit: bool) {
        let Some(session) = self.session_mut(id) else { return };
        session.scratch_active = !session.scratch_active;
        let shown = session.scratch_active;
        if emit {
            self.emit_pane_visibility(EventKind::PaneScratch, id, shown);
        }
    }

    /// Closes the scratch terminal: hides it and tears its terminal down, ending the Live scratch's live session its
    /// shell ran in, so the next show starts fresh (upstream's `closeScratch`). False without a scratch terminal: a
    /// restored Live scratch with no terminal yet keeps its live session.
    pub fn close_scratch(&mut self, id: Uuid, emit: bool) -> bool {
        self.dispose_pane_mailbox(id, StatusPane::Scratch);
        self.clear_progress(id, ZoomSurface::Scratch, ProgressClearReason::Closed);
        let Some(session) = self.session_mut(id) else {
            return false;
        };
        // a server scratch chosen but not started yet ends with the close too
        session.scratch_identity = None;
        if !session.scratch_surface.is_present() {
            return false;
        }
        // a requested-Live fallback runs a plain shell beside the live session it keeps for the next Live launch
        let live = session.live_scratch_identity.filter(|identity| {
            session
                .scratch_surface
                .get()
                .is_some_and(|surface| Uuid::parse_str(surface.pane_token()).ok() == Some(*identity))
        });
        let was_shown = session.scratch_active;
        session.scratch_active = false;
        if session.search.owner == Some(StatusPane::Scratch) {
            session.search.clear();
        }
        let removal = session.pane_text_removal(StatusPane::Scratch);
        session.pane_backgrounds.scratch = None;
        session.scratch_surface.teardown();
        session.scratch_cwd = None;
        self.outbox.removed_watermarks.extend(removal);
        if was_shown && emit {
            self.emit_pane_visibility(EventKind::PaneScratch, id, false);
        }
        self.clear_pane_status(id, StatusPane::Scratch);
        if let Some(identity) = live {
            self.end_live_scratch(id, identity);
        }
        true
    }

    /// Closes the scratch and ends the session's saved Live scratch whatever its terminal runs, so `session.scratch
    /// --command` starts its program in a new live session (upstream's `replaceScratch`). False with neither to end.
    pub fn replace_scratch(&mut self, id: Uuid, emit: bool) -> bool {
        let closed = self.close_scratch(id, emit);
        let Some(identity) = self.session(id).and_then(|session| session.live_scratch_identity) else {
            return closed;
        };
        // a relaunch restores it hidden with no terminal; a requested-Live fallback shows a plain shell beside it
        self.messages.dispose(identity);
        if let Some(session) = self.session_mut(id) {
            session.pane_backgrounds.scratch = None;
            session.scratch_cwd = None;
        }
        self.clear_pane_status(id, StatusPane::Scratch);
        self.end_live_scratch(id, identity);
        true
    }

    /// Records `identity` as the live session behind the Live scratch of a local terminal row, so a relaunch adopts it
    /// (upstream's `recordLiveScratch`).
    pub fn record_live_scratch(&mut self, id: Uuid, identity: Uuid) {
        let Some(session) = self.session_mut(id).filter(|session| {
            session.remote_host().is_none()
                && session.content() == SessionContent::Terminal
                && session.live_scratch_identity != Some(identity)
        }) else {
            return;
        };
        session.live_scratch_identity = Some(identity);
        self.save();
        self.schedule_tree_changed();
    }

    /// Drops a saved Live scratch a launch that did not request Live sessions cannot use, leaving its live session to
    /// the launch reap (upstream's `forgetSavedScratch`).
    pub fn forget_saved_scratch(&mut self, id: Uuid) {
        let Some(session) = self
            .session_mut(id)
            .filter(|session| session.live_scratch_identity.is_some())
        else {
            return;
        };
        session.live_scratch_identity = None;
        self.save();
        self.schedule_tree_changed();
    }

    /// Ends the Live scratch `identity` of session `id`: its live session and lead go with the next commit.
    fn end_live_scratch(&mut self, id: Uuid, identity: Uuid) {
        self.outbox.finalized_panes.push(identity);
        if let Some(session) = self.session_mut(id) {
            session.live_scratch_identity = None;
        }
        self.save();
        self.schedule_tree_changed();
    }

    /// `pane.split`/`pane.scratch` with `shown` or `hidden` (upstream's `emitPaneVisibility`).
    pub(super) fn emit_pane_visibility(&mut self, kind: EventKind, id: Uuid, shown: bool) {
        let workspace = self.workspace_for_session(id).map(Workspace::id);
        let name = self.session(id).map(Session::display_name);
        let payload = EventPayload {
            name,
            status: Some(if shown { "shown" } else { "hidden" }.to_owned()),
            ..EventPayload::default()
        };
        self.emit(kind, workspace, Some(id), payload);
    }

    /// Drops what pane `pane` of session `id` owned when its program is replaced in place (upstream's
    /// `clearPaneOwnedState`, a restart): a HUD or ask scoped to it, its pane overlay, a status it set, and its captured
    /// command. The scratch owns none of these.
    pub fn clear_pane_owned_state(&mut self, id: Uuid, pane: StatusPane) {
        let (identity, overlay) = match pane {
            StatusPane::Left => (self.session(id).map(|session| session.pane_identity), OverlayPane::Left),
            StatusPane::Right => (
                self.session(id).and_then(|session| session.split_pane_identity),
                OverlayPane::Right,
            ),
            StatusPane::Scratch => return,
        };
        self.close_hud_owned_by(id, identity);
        self.cancel_ask_owned_by(id, identity);
        self.close_pane_overlay(id, overlay);
        // one handed to a viewer lives in the remote slot only, and the pane's kill does not end its job
        self.close_remote_overlay(id, Some(overlay));
        self.clear_pane_status(id, pane);
        self.clear_progress(id, ZoomSurface::of_pane(pane), ProgressClearReason::Replaced);
        if let Some(restore) = self.session_mut(id).and_then(|session| session.pane_restore_mut(pane)) {
            restore.marks = CommandMarks::default();
        }
        // saved at once: an idle shell in the new program's place gives the next sample nothing to write
        if self
            .session_mut(id)
            .is_some_and(|session| session.record_foreground_sample(None, "", pane))
        {
            self.save();
        }
    }

    /// After a promotion the exited primary's status and work (left or untagged) die with it and the survivor's
    /// follow it as left; a scratch tag stays.
    fn retag_promoted_indicator(&mut self, id: Uuid) {
        let Some(session) = self.session_mut(id) else {
            return;
        };
        session.pane_activity.promote_split();
        let indicator = session.agent_indicator.clone();
        let owner_unknown = self
            .session(id)
            .and_then(Session::remote_presentation)
            .is_some_and(super::RemotePresentationState::status_owner_unknown);
        if indicator.status == AgentStatus::Idle || owner_unknown {
            return;
        }
        match indicator.status_pane.unwrap_or(StatusPane::Left) {
            StatusPane::Left => self.show_remaining_activity(id),
            StatusPane::Right => {
                let promoted = AgentIndicator {
                    status_pane: Some(StatusPane::Left),
                    ..indicator
                };
                // a re-tag, not a write: the setter would take a mirrored glyph away from the bridge
                let bridged = self
                    .session(id)
                    .and_then(Session::remote_presentation)
                    .is_some_and(|state| state.status_bridged);
                self.set_agent_indicator(promoted, id);
                if let Some(state) = self
                    .session_mut(id)
                    .and_then(|session| session.remote_presentation.as_mut())
                {
                    state.status_bridged = bridged;
                }
            }
            StatusPane::Scratch => {}
        }
    }
}

/// The field exchange of [`AppStore::swap_panes`], both slots known present.
fn swap_pane_fields(session: &mut Session) {
    let primary_cwd = session.effective_cwd().to_owned();
    let split_cwd = session.cwd_for(StatusPane::Right).to_owned();
    std::mem::swap(&mut session.surface, &mut session.split_surface);
    if let Some(split_identity) = session.split_pane_identity {
        session.split_pane_identity = Some(session.pane_identity);
        session.pane_identity = split_identity;
    }
    session.current_cwd = Some(split_cwd);
    session.split_cwd = Some(primary_cwd.clone());
    session.initial_split_cwd = Some(primary_cwd);
    std::mem::swap(&mut session.osc_title, &mut session.split_title);
    std::mem::swap(&mut session.restore, &mut session.split_restore);
    std::mem::swap(&mut session.launch, &mut session.split_launch);
    std::mem::swap(&mut session.shell_profile, &mut session.split_shell_profile);
    let backgrounds = &mut session.pane_backgrounds;
    std::mem::swap(&mut backgrounds.left, &mut backgrounds.right);
    session.search.owner = session.search.owner.map(other_pane);
    session.pane_activity.swap_split();
    let owner_unknown = session
        .remote_presentation
        .as_ref()
        .is_some_and(super::RemotePresentationState::status_owner_unknown);
    let indicator = &mut session.agent_indicator;
    indicator.status_pane = if indicator.status == AgentStatus::Idle {
        None
    } else if owner_unknown {
        indicator.status_pane
    } else {
        match indicator.status_pane {
            None | Some(StatusPane::Left) => Some(StatusPane::Right),
            Some(StatusPane::Right) => Some(StatusPane::Left),
            Some(StatusPane::Scratch) => Some(StatusPane::Scratch),
        }
    };
    session.split.focused = !session.split.focused;
    session.pane_overlays.swap();
    session.remote_overlays.swap_panes();
}

/// Whether either pane holds an overlay, here or handed to a viewer (upstream's `holdsPaneOverlay`): what a swap or a
/// promotion moves.
fn holds_pane_overlay(session: &Session) -> bool {
    [OverlayPane::Left, OverlayPane::Right]
        .into_iter()
        .any(|pane| session.pane_overlay(pane).is_some() || session.remote_overlays.slot(Some(pane)).is_some())
}

/// The other pane of a split; the scratch stays.
fn other_pane(pane: StatusPane) -> StatusPane {
    match pane {
        StatusPane::Left => StatusPane::Right,
        StatusPane::Right => StatusPane::Left,
        StatusPane::Scratch => StatusPane::Scratch,
    }
}

/// Whether `session`'s split has no terminal yet a live session of this instance's that `probes` answer for and do
/// not find gone.
fn hidden_split_runs(session: &Session, probes: &DaemonProbes) -> bool {
    session.split.exists
        && session.remote_presentation.is_none()
        && session.split_pane_identity.is_some_and(|split| {
            session.locally_managed_pane_identities().contains(&split)
                && probes.probe(split).is_some_and(|probe| probe != DaemonProbe::Absent)
        })
}

/// The model side of [`AppStore::close_primary_pane`] with a survivor in the split slot.
fn promote_split_survivor(session: &mut Session) {
    session.surface.teardown();
    // the pane overlays follow their panes: the exiting primary's dies with it, the survivor's moves left with its
    // exit status
    session.pane_overlays.teardown(OverlayPane::Left);
    session.pane_overlays.promote();
    // the whole slot, so the survivor keeps its progress report
    session.surface = std::mem::take(&mut session.split_surface);
    if let Some(survivor) = session.surface.get_mut() {
        survivor.promote_to_primary();
    }
    let backgrounds = &mut session.pane_backgrounds;
    backgrounds.left = backgrounds.right.take();
    session.pane_identity = session.split_pane_identity.take().unwrap_or_else(Uuid::new_v4);
    session.split = SplitLayout::default();
    session.launch = std::mem::take(&mut session.split_launch);
    session.shell_profile = session.split_shell_profile.take();
    session.current_cwd = session
        .split_cwd
        .take()
        .or_else(|| session.initial_split_cwd.take())
        .or_else(|| session.current_cwd.take());
    session.initial_split_cwd = None;
    session.osc_title = session.split_title.take();
    // as upstream: the pin, the capture and the armed override follow the survivor. The capture still armed for
    // this launch follows it too (upstream leaves it in the split slot): a survivor whose paced grant arrives after
    // the promotion still replays it, and the next split the session opens does not inherit a gone pane's program
    session.restore = std::mem::take(&mut session.split_restore);
    // a search the survivor owned follows it into the left role; the exited primary's ends
    match session.search.owner {
        Some(StatusPane::Right) => session.search.owner = Some(StatusPane::Left),
        Some(StatusPane::Scratch) => {}
        Some(StatusPane::Left) | None => session.search.clear(),
    }
}
