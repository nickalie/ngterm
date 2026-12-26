//! Overlays handed to the viewer presenting a session, on the origin (upstream's `RemoteOverlays.swift` and the model
//! half of `AppStore+RemoteOverlay.swift`).
//!
//! A slot reserved for a remote job, or for a page the presenter shows (a [`RemotePage`], upstream's
//! `AppStore+RemotePage.swift` model half), covers nothing here, but a second overlay cannot open on it until the job
//! or the page ends. What a change needs beyond the model (telling the presenter, cancelling the job, settling the
//! page's outcome) is queued as a [`RemoteOverlayChange`] for the core, as the store cannot reach the presentation
//! hub, the job table or the page outcomes.
//!
//! A page whose presenter, or whose channel's helper here or there (`page.detached`), went is parked rather than ended
//! (an extension beyond upstream, whose presenter loss ends every page): its slot stays reserved and its outcome pending until a later presenter that
//! speaks pages is handed it again, it goes back into its slot here ([`AppStore::mount_remote_page`]), or it is closed
//! here.

use std::borrow::Cow;
use std::collections::HashMap;
use std::time::Instant;

use uuid::Uuid;

use super::{AppStore, OverlayPane, OverlayPointSize, Session, StatusPane};
use crate::html::markdown_page::MarkdownLinkGrant;
use crate::html::{HtmlOverlay, HtmlPageInfo};
use crate::remote::frames::{PresentationPageAction, PresentationPageCommand, PresentationPageState};

/// A session overlay slot reserved for a job a viewer presents (upstream's `RemoteOverlaySlot`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteOverlaySlot {
    pub job: String,
    /// The pane the slot covers, `None` for the session-wide slot. Follows its pane across a swap.
    pub pane: Option<OverlayPane>,
    /// The token of the viewer the job was handed to ([`crate::remote::hub::SubscriberId::generation`]), or 0 while it
    /// is held for no viewer: unpresented on a headless origin, or a page parked after its viewer let it go. Only
    /// that stream can still reach it.
    pub owner: i64,
    /// The size requested for a session-wide overlay, `None` for full. What the viewer applied is not known.
    pub size_percent: Option<i64>,
    /// Requested point axes retained even when an older presenter cannot apply them.
    pub points: OverlayPointSize,
    /// The viewer's surface stays up after the program ends (`--wait`), which keeps the slot held until it closes.
    pub wait: bool,
    /// The program ended, its result recorded, while a held surface keeps the slot.
    pub ended: bool,
    /// What the slot holds instead of a program; `job` is then the page's id.
    pub page: Option<RemotePage>,
    /// A picture the presenter fitted itself, whose points only it knows (upstream's `presenterSized`): a point resize
    /// sends only its own axes to merge into them, until a resize replaces the size whole.
    pub presenter_sized: bool,
    /// The program's request as opened, kept for a headless origin to hand to each presenter its job is offered to
    /// (upstream's `RemoteOverlaySlot.request`); `None` for a page.
    pub request: Option<crate::remote::frames::PresentationOverlay>,
}

/// A visibility sent to the presenter and not yet echoed back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct VisibilityRequest {
    hidden: bool,
    seq: i64,
}

/// Where a page was before the viewer that holds it, or held it last, and what became of it there.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PageHold {
    /// The page left its slot here or a phone held it, so it goes back into that slot, also after a restart.
    pub comes_home: bool,
    /// The page was open before the viewer got it, and the viewer did not load it yet.
    pub arriving: bool,
    /// The phone that lost the page, got it again and did not load it since.
    pub retried_on: Option<i64>,
    /// The offer of the last copy that a phone lost: a close of that copy can arrive after the page was offered again.
    pub withdrawn: Option<i64>,
}

impl PageHold {
    fn handed_to(&mut self, owner: i64) {
        if self.retried_on != Some(owner) {
            self.arriving = true;
            self.retried_on = None;
        }
    }

    fn loaded(&mut self) {
        self.arriving = false;
        self.retried_on = None;
    }
}

/// A page a reserved slot holds (upstream's `RemotePage`): the origin's record of what it opened, and what the
/// presenter last reported it shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemotePage {
    pub overlay: HtmlOverlay,
    /// Claims the page channel once; never reported.
    pub token: String,
    /// Until when a file page's channel may be claimed.
    pub claim_deadline: Instant,
    pub claimed: bool,
    /// The visibility the presenter last reported; while parked, the one it is handed on with.
    pub hidden: bool,
    /// The page's own `#rrggbb` background, sent again when it is handed to a later presenter.
    pub background_color: Option<String>,
    /// No presenter shows the page: it waits, its slot reserved and its outcome pending, for the next presenter that
    /// speaks pages or for its slot here ([`PageHold::comes_home`]).
    pub parked: bool,
    /// The number of the last hand-over, which no other hand-over has: it alone ties a report to the page, also after
    /// the page was parked. `None` for a viewer without `offer.id`.
    pub offer: Option<i64>,
    /// An image page's probed size, which it travels with: sent again when it is handed to a later presenter.
    pub image_pixels: Option<crate::html::image_page::ImagePixels>,
    /// The link grant the page was opened with (upstream's held request): each hand-on offers it again, so a presenter
    /// that follows links gets it back after one that did not.
    pub held_links: Option<MarkdownLinkGrant>,
    pub hold: PageHold,
    requested: Option<VisibilityRequest>,
    last_seq: i64,
}

impl RemotePage {
    #[must_use]
    pub fn new(overlay: HtmlOverlay, token: String, claim_deadline: Instant) -> Self {
        Self {
            held_links: overlay.markdown_links.clone(),
            overlay,
            token,
            claim_deadline,
            claimed: false,
            hidden: false,
            background_color: None,
            parked: false,
            offer: None,
            image_pixels: None,
            hold: PageHold::default(),
            requested: None,
            last_seq: 0,
        }
    }

    /// The page as it was opened: its held link grant, and the navigation that came with it, back on the record.
    #[must_use]
    pub fn as_opened(&self) -> Cow<'_, HtmlOverlay> {
        match &self.held_links {
            Some(grant) if self.overlay.markdown_links.is_none() => {
                let mut page = self.overlay.clone();
                page.markdown_links = Some(grant.clone());
                page.flags.navigation = true;
                Cow::Owned(page)
            }
            _ => Cow::Borrowed(&self.overlay),
        }
    }

    /// Parks the page: a visibility asked for and not yet echoed is the one it is handed on with.
    pub(crate) fn park(&mut self) {
        self.hidden = self.effective_hidden();
        self.requested = None;
        self.parked = true;
    }

    /// Hands the parked page on under a fresh claim `token`, its load state starting over as a new page's does; the
    /// number of the hide to replay when it was hidden.
    pub(crate) fn hand_on(&mut self, token: String, claim_deadline: Instant) -> Option<i64> {
        self.parked = false;
        self.token = token;
        self.claim_deadline = claim_deadline;
        self.claimed = false;
        self.overlay.load_state = crate::html::HtmlLoadState::Loading;
        self.overlay.load_error = None;
        self.overlay.current = None;
        self.hidden.then(|| self.request(true))
    }

    /// What a toggle and a visibility reply go by (upstream's `effectiveHidden`): an unacknowledged request, else the
    /// presenter's last report, so a hide made on the presenter turns the next toggle into a show.
    #[must_use]
    pub fn effective_hidden(&self) -> bool {
        self.requested.map_or(self.hidden, |requested| requested.hidden)
    }

    /// The next command's sequence number.
    pub(crate) fn next_seq(&mut self) -> i64 {
        self.last_seq += 1;
        self.last_seq
    }

    /// Records a visibility request and gives its sequence number.
    pub(crate) fn request(&mut self, hidden: bool) -> i64 {
        let seq = self.next_seq();
        self.requested = Some(VisibilityRequest { hidden, seq });
        seq
    }

    /// Takes the presenter's report (upstream's `apply`); whether the reported visibility, a log's following, the search
    /// query or the wrap changed, the counts alone never counting. A report echoing
    /// the pending request's sequence settles it; an older one leaves the request pending.
    pub(crate) fn apply(&mut self, state: &PresentationPageState) -> bool {
        let was_hidden = self.hidden;
        self.overlay.load_state = state.load;
        if state.load == crate::html::HtmlLoadState::Loaded {
            self.hold.loaded();
        }
        self.overlay.load_error.clone_from(&state.error);
        self.overlay.current = state.address.as_ref().map(|address| HtmlPageInfo {
            page: address.clone(),
            title: state.title.clone(),
            can_go_back: state.can_go_back,
            can_go_forward: state.can_go_forward,
        });
        self.hidden = state.hidden;
        if self
            .requested
            .is_some_and(|requested| state.applied_seq >= requested.seq)
        {
            self.requested = None;
        }
        let text_changed = state
            .text
            .as_ref()
            .is_some_and(|text| crate::remote::remote_text::mirror(&mut self.overlay, text));
        was_hidden != self.hidden || text_changed
    }
}

/// A session's remote overlay state on the origin: the reserved slots, and per slot the failure a remote job ended
/// with, which `session.overlay.result` reports until the next open there (upstream's `RemoteOverlays`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RemoteOverlays {
    slots: Vec<RemoteOverlaySlot>,
    failures: [Option<String>; 3],
    /// By page taken back here, its last command number, so a page offered out again never reuses a number that a late
    /// result of its earlier copy names (upstream's `seqFloors`).
    seq_floors: HashMap<String, i64>,
}

/// The failure index of a slot: the session-wide one, then the panes.
fn failure_index(pane: Option<OverlayPane>) -> usize {
    match pane {
        None => 0,
        Some(OverlayPane::Left) => 1,
        Some(OverlayPane::Right) => 2,
    }
}

impl RemoteOverlays {
    #[must_use]
    pub fn slots(&self) -> &[RemoteOverlaySlot] {
        &self.slots
    }

    #[must_use]
    pub fn slot(&self, pane: Option<OverlayPane>) -> Option<&RemoteOverlaySlot> {
        self.slots.iter().find(|slot| slot.pane == pane)
    }

    #[must_use]
    pub fn slot_of_job(&self, job: &str) -> Option<&RemoteOverlaySlot> {
        self.slots.iter().find(|slot| slot.job == job)
    }

    /// Runs `change` on the page held under `job` (upstream's `updatePage`); `None` when no slot holds one.
    pub(crate) fn update_page<R>(&mut self, job: &str, change: impl FnOnce(&mut RemotePage) -> R) -> Option<R> {
        self.slots
            .iter_mut()
            .find(|slot| slot.job == job)
            .and_then(|slot| slot.page.as_mut())
            .map(change)
    }

    /// Parks every page viewer `owner` shows but the `kept` jobs, held for none, so the same viewer can take them back; the pages parked
    /// now.
    fn park_pages(&mut self, owner: i64, kept: &[String]) -> Vec<Uuid> {
        let mut parked = Vec::new();
        for slot in self
            .slots
            .iter_mut()
            .filter(|slot| slot.owner == owner && !kept.contains(&slot.job))
        {
            if let Some(page) = slot.page.as_mut().filter(|page| !page.parked) {
                page.park();
                parked.push(page.overlay.id);
                slot.owner = 0;
            }
        }
        parked
    }

    #[must_use]
    pub fn failure(&self, pane: Option<OverlayPane>) -> Option<&str> {
        self.failures[failure_index(pane)].as_deref()
    }

    /// The slots, to change what a test needs changed in one.
    #[cfg(test)]
    pub(crate) fn slots_mut(&mut self) -> &mut [RemoteOverlaySlot] {
        &mut self.slots
    }

    /// The held program under `job` is offered to the viewer whose token is `owner`.
    fn offer(&mut self, job: &str, owner: i64, wait: bool) {
        if let Some(slot) = self.slots.iter_mut().find(|slot| slot.job == job) {
            slot.owner = owner;
            slot.wait = wait;
        }
    }

    pub(crate) fn reserve(&mut self, mut slot: RemoteOverlaySlot) {
        self.failures[failure_index(slot.pane)] = None;
        if let (Some(page), Some(floor)) = (&mut slot.page, self.seq_floors.remove(&slot.job)) {
            page.last_seq = floor;
        }
        self.slots.push(slot);
    }

    /// The program ended: the slot is freed, unless a held surface still occupies it on the viewer.
    pub(crate) fn end(&mut self, job: &str) -> Option<RemoteOverlaySlot> {
        let index = self.slots.iter().position(|slot| slot.job == job)?;
        let slot = self.slots[index].clone();
        if slot.wait {
            self.slots[index].ended = true;
        } else {
            self.slots.remove(index);
        }
        Some(slot)
    }

    /// The viewer's surface is gone: a slot whose program ended is freed; a running one is freed when it ends.
    pub(crate) fn surface_gone(&mut self, job: &str) {
        let Some(index) = self.slots.iter().position(|slot| slot.job == job) else {
            return;
        };
        if self.slots[index].ended {
            self.slots.remove(index);
        } else {
            self.slots[index].wait = false;
        }
    }

    /// Records a resize; `presenter_sized` keeps the presenter's own fit, which only a point resize does.
    pub(crate) fn resize(
        &mut self,
        job: &str,
        size_percent: Option<i64>,
        points: OverlayPointSize,
        presenter_sized: bool,
    ) {
        if let Some(slot) = self.slots.iter_mut().find(|slot| slot.job == job) {
            slot.size_percent = size_percent;
            slot.points = points;
            slot.presenter_sized = presenter_sized;
        }
    }

    pub(crate) fn remove(&mut self, job: &str) {
        self.slots.retain(|slot| slot.job != job);
    }

    /// The origin swapped its panes: each pane's slot and result go with it.
    pub(crate) fn swap_panes(&mut self) {
        for slot in &mut self.slots {
            slot.pane = slot.pane.map(|pane| match pane {
                OverlayPane::Left => OverlayPane::Right,
                OverlayPane::Right => OverlayPane::Left,
            });
        }
        self.failures.swap(1, 2);
    }

    /// The split was promoted to the primary pane, whose own slot is already dropped.
    pub(crate) fn promote_right(&mut self) {
        for slot in &mut self.slots {
            if slot.pane == Some(OverlayPane::Right) {
                slot.pane = Some(OverlayPane::Left);
            }
        }
        self.failures[1] = self.failures[2].take();
    }

    pub(crate) fn record_failure(&mut self, name: &str, pane: Option<OverlayPane>) {
        self.failures[failure_index(pane)] = Some(name.to_owned());
    }

    /// A local open on the slot starts a new result, as the local exit code does.
    pub(crate) fn clear_failure(&mut self, pane: Option<OverlayPane>) {
        self.failures[failure_index(pane)] = None;
    }
}

/// What the model changed about a slot a viewer holds, for the core to carry out, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteOverlayChange {
    /// A program overlay closed: its `owner` takes its surface down and the job is cancelled.
    Closed { session: Uuid, job: String, owner: i64 },
    /// A page closed here: its `owner` takes it down when it was `shown` there (a parked page is shown nowhere), and
    /// its outcome is dismissed unless it was answered.
    PageClosed {
        session: Uuid,
        page: Uuid,
        shown: bool,
        owner: i64,
    },
    /// A page's visibility was asked for (upstream's `sendRemotePageCommand` from `setOverlaysHidden`).
    PageCommand {
        session: Uuid,
        command: PresentationPageCommand,
    },
}

/// What follows a parked page's fresh request to the presenter it is handed on to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HandedOn {
    /// It shows as a new page does.
    Shown,
    /// It was hidden: the hide numbered `seq` goes right after the request.
    Hidden(i64),
}

/// How a remote job ended, as the slot's result records it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteOverlayOutcome {
    Exited(i32),
    /// A failure name (`canceled`, `launch-failed`, `unknown`).
    Failed(String),
}

impl Session {
    /// The overlay slots a viewer's presenter holds and the outcomes of remote jobs.
    #[must_use]
    pub fn remote_overlays(&self) -> &RemoteOverlays {
        &self.remote_overlays
    }

    /// Whether the slot `pane` addresses is taken by an overlay here (upstream's `localOverlayHolds`).
    #[must_use]
    pub fn local_overlay_holds(&self, pane: Option<OverlayPane>) -> bool {
        match pane {
            None => self.cover_overlay_active(),
            Some(pane) => self.pane_overlay(pane).is_some(),
        }
    }

    /// Whether the row holds something of this machine's that closing it would end: a scratch shell or an overlay.
    #[must_use]
    pub fn holds_local_work(&self) -> bool {
        self.scratch_surface.is_present() || self.any_local_overlay_holds()
    }

    /// Whether the pane that set the row's status still holds local work there: the scratch for a scratch status, an
    /// overlay on that pane or over the whole row for a split pane's status, and any overlay for an untagged status,
    /// which an overlay's program also writes.
    #[must_use]
    pub fn status_pane_holds_local_work(&self) -> bool {
        let pane = match self.agent_indicator.status_pane {
            Some(StatusPane::Scratch) => return self.scratch_surface.is_present(),
            None => return self.any_local_overlay_holds(),
            Some(StatusPane::Left) => OverlayPane::Left,
            Some(StatusPane::Right) => OverlayPane::Right,
        };
        self.local_overlay_holds(None) || self.local_overlay_holds(Some(pane))
    }

    fn any_local_overlay_holds(&self) -> bool {
        [None, Some(OverlayPane::Left), Some(OverlayPane::Right)]
            .into_iter()
            .any(|pane| self.local_overlay_holds(pane))
    }
}

impl AppStore {
    /// Reserves the slot `slot.pane` of session `session` for a remote job and clears that slot's last result, as a
    /// local open clears it. False for an unknown session.
    pub fn reserve_remote_overlay(&mut self, session: Uuid, slot: RemoteOverlaySlot) -> bool {
        let Some(found) = self.session_mut(session) else {
            return false;
        };
        let pane = slot.pane;
        found.remote_overlays.reserve(slot);
        match pane {
            Some(pane) => found.pane_overlays.slot_mut(pane).exit_code = None,
            None => found.overlay.exit_code = None,
        }
        self.schedule_tree_changed();
        true
    }

    /// Records a remote job's first outcome into its slot's result, and frees the slot unless a held `--wait` surface
    /// still occupies it on the viewer (upstream's `finishRemoteOverlay`).
    pub fn finish_remote_overlay(&mut self, session: Uuid, job: &str, outcome: &RemoteOverlayOutcome) {
        let Some(slot) = self
            .tracking_remote_slots(session, |overlays| overlays.end(job))
            .flatten()
        else {
            return;
        };
        let Some(found) = self.session_mut(session) else {
            return;
        };
        match outcome {
            RemoteOverlayOutcome::Exited(code) => match slot.pane {
                Some(pane) => found.pane_overlays.slot_mut(pane).exit_code = Some(*code),
                None => found.overlay.exit_code = Some(*code),
            },
            RemoteOverlayOutcome::Failed(name) => found.remote_overlays.record_failure(name, slot.pane),
        }
    }

    /// Closes the remote overlay on a slot (upstream's `closeRemoteOverlay`): its surface counts as gone and the core
    /// is asked to take the presenter's surface down and cancel the job. It reports the request, not the program's end.
    /// False when no viewer holds the slot.
    pub fn close_remote_overlay(&mut self, session: Uuid, pane: Option<OverlayPane>) -> bool {
        let Some(found) = self.session_mut(session) else {
            return false;
        };
        let Some(slot) = found.remote_overlays.slot(pane) else {
            return false;
        };
        let (job, owner) = (slot.job.clone(), slot.owner);
        if let Some(page) = &slot.page {
            let shown = !page.parked;
            if let Some(page) = self.end_remote_page(session, &job) {
                self.remote_overlay_changes.push(RemoteOverlayChange::PageClosed {
                    session,
                    page,
                    shown,
                    owner,
                });
            }
            return true;
        }
        self.tracking_remote_slots(session, |overlays| overlays.surface_gone(&job));
        self.remote_overlay_changes
            .push(RemoteOverlayChange::Closed { session, job, owner });
        true
    }

    /// Drops the reservation of the page held under `job` (upstream's `endRemotePage`, its outcome left to the
    /// caller); the page's id, `None` when no slot holds that page.
    pub fn end_remote_page(&mut self, session: Uuid, job: &str) -> Option<Uuid> {
        let page = self
            .session(session)?
            .remote_overlays
            .slot_of_job(job)?
            .page
            .as_ref()?
            .overlay
            .id;
        self.tracking_remote_slots(session, |overlays| overlays.remove(job));
        Some(page)
    }

    /// Marks the page held under `job` claimed, so its token admits no second channel (upstream's
    /// `claimRemotePage` model half).
    pub(crate) fn claim_remote_page(&mut self, session: Uuid, job: &str) {
        if let Some(found) = self.session_mut(session) {
            found.remote_overlays.update_page(job, |page| page.claimed = true);
        }
    }

    /// Applies what the presenter reported about page `state.page` (upstream's `receiveRemotePageFrame` state arm):
    /// the tree changes when the reported visibility, a log's following, the search query or the wrap did.
    pub fn apply_remote_page_state(&mut self, session: Uuid, state: &PresentationPageState) {
        let changed = self
            .session_mut(session)
            .and_then(|found| found.remote_overlays.update_page(&state.page, |page| page.apply(state)))
            .unwrap_or(false);
        if changed {
            self.schedule_tree_changed();
        }
    }

    /// Numbers a command for the page in `pane`'s slot (upstream's `sendRemotePageCommand` model half): a hide or a
    /// show is recorded as the pending visibility. The page's id on the wire and the command's number, `None` without
    /// a page there.
    pub(crate) fn number_remote_page_command(
        &mut self,
        session: Uuid,
        pane: Option<OverlayPane>,
        action: PresentationPageAction,
    ) -> Option<(String, i64)> {
        let found = self.session_mut(session)?;
        let job = found
            .remote_overlays
            .slot(pane)
            .filter(|slot| slot.page.is_some())?
            .job
            .clone();
        let seq = found.remote_overlays.update_page(&job, |page| match action {
            PresentationPageAction::Hide => page.request(true),
            PresentationPageAction::Show => page.request(false),
            _ => page.next_seq(),
        })?;
        Some((job, seq))
    }

    /// Numbers a text action for page `job` of `session` (upstream's `nextSeq` in `remoteTextAction`); `None` without
    /// that page.
    pub(crate) fn number_remote_text_command(&mut self, session: Uuid, job: &str) -> Option<i64> {
        self.session_mut(session)?
            .remote_overlays
            .update_page(job, RemotePage::next_seq)
    }

    /// Takes the text state a presenter's result carried into page `job` of `session` (upstream's `apply(_ text:)`),
    /// emitting `tree.changed` on a change of following, query or wrap.
    pub(crate) fn mirror_remote_text(
        &mut self,
        session: Uuid,
        job: &str,
        text: &crate::remote::frames::PresentationTextState,
    ) {
        let changed = self
            .session_mut(session)
            .and_then(|found| {
                found
                    .remote_overlays
                    .update_page(job, |page| crate::remote::remote_text::mirror(&mut page.overlay, text))
            })
            .unwrap_or(false);
        if changed {
            self.schedule_tree_changed();
        }
    }

    /// The viewer closed its surface for `job`, so a slot held only for that surface is freed.
    pub fn remote_overlay_surface_closed(&mut self, session: Uuid, job: &str) {
        self.tracking_remote_slots(session, |overlays| overlays.surface_gone(job));
    }

    /// Asks for `hidden` on the page in `pane`'s slot (upstream's `setOverlaysHidden` page arm): a page a presenter
    /// shows gets a numbered command when its pending or reported visibility differs, a parked one records it.
    pub(super) fn request_remote_page_hidden(&mut self, session: Uuid, pane: Option<OverlayPane>, hidden: bool) {
        use crate::remote::frames::{PresentationPageAction, PresentationPageCommand};
        if self.set_parked_page_hidden(session, pane, hidden) {
            return;
        }
        let differs = self
            .session(session)
            .and_then(|found| found.remote_overlays.slot(pane))
            .and_then(|slot| slot.page.as_ref())
            .is_some_and(|page| page.effective_hidden() != hidden);
        if !differs {
            return;
        }
        let action = if hidden {
            PresentationPageAction::Hide
        } else {
            PresentationPageAction::Show
        };
        if let Some((page, seq)) = self.number_remote_page_command(session, pane, action) {
            let command = PresentationPageCommand {
                width: None,
                height: None,
                page,
                seq,
                action,
                size_percent: None,
                merge: None,
                toggle: None,
                query: None,
                step: None,
                file: None,
            };
            self.remote_overlay_changes
                .push(RemoteOverlayChange::PageCommand { session, command });
        }
    }

    /// Records the size asked of a session-wide remote overlay.
    pub fn resize_remote_overlay(
        &mut self,
        session: Uuid,
        job: &str,
        size_percent: Option<i64>,
        points: OverlayPointSize,
        presenter_sized: bool,
    ) {
        if let Some(found) = self.session_mut(session) {
            found.remote_overlays.resize(job, size_percent, points, presenter_sized);
        }
    }

    /// Viewer `owner` is gone or gave up the program overlays it showed for `session`: each of their slots' surface
    /// counts as gone (upstream's `remoteOverlayOwnerLost`), but for the `kept` jobs. Their jobs are returned, for the caller to cancel the
    /// unclaimed ones.
    pub fn remote_overlay_surfaces_gone(&mut self, session: Uuid, owner: i64, kept: &[String]) -> Vec<String> {
        self.tracking_remote_slots(session, |overlays| {
            let jobs: Vec<String> = overlays
                .slots()
                .iter()
                .filter(|slot| slot.page.is_none() && slot.owner == owner && !kept.contains(&slot.job))
                .map(|slot| slot.job.clone())
                .collect();
            for job in &jobs {
                overlays.surface_gone(job);
            }
            jobs
        })
        .unwrap_or_default()
    }

    /// The held program under `job` was offered to viewer `owner`: its slot is held for that viewer, and for its surface after the program ends when the request asked to `wait`.
    pub(crate) fn offer_remote_overlay(&mut self, session: Uuid, job: &str, owner: i64, wait: bool) {
        if let Some(found) = self.session_mut(session) {
            found.remote_overlays.offer(job, owner, wait);
        }
    }

    /// Viewer `owner` is gone or gave up the pages it showed for `session`: each but the `kept` jobs is parked for the
    /// next viewer. The pages parked now are returned, for the caller to shut their channels.
    pub fn park_remote_pages(&mut self, session: Uuid, owner: i64, kept: &[String]) -> Vec<Uuid> {
        let Some(found) = self.session_mut(session) else {
            return Vec::new();
        };
        let pages = found.remote_overlays.park_pages(owner, kept);
        if !pages.is_empty() {
            self.schedule_tree_changed();
        }
        pages
    }

    /// Parks the page held under `job`, its channel's helper gone or its claim expired while its presenter stays;
    /// whether a page shown there was parked now.
    pub(crate) fn park_remote_page(&mut self, session: Uuid, job: &str) -> bool {
        let parked = self
            .session_mut(session)
            .and_then(|found| {
                found.remote_overlays.update_page(job, |page| {
                    let shown = !page.parked;
                    page.park();
                    shown
                })
            })
            .unwrap_or(false);
        if parked {
            self.schedule_tree_changed();
        }
        parked
    }

    /// Parks the page under `job` for any viewer, the one that shows it now included; whether it was shown.
    pub(crate) fn release_remote_page(&mut self, session: Uuid, job: &str) -> bool {
        let parked = self.park_remote_page(session, job);
        if parked && let Some(found) = self.session_mut(session) {
            found.remote_overlays.offer(job, 0, false);
        }
        parked
    }

    /// Records that the viewer that holds the page under `job` lost it, and if it gets the page again (`retries`).
    pub(crate) fn note_remote_page_loss(&mut self, session: Uuid, job: &str, retries: bool) {
        if let Some(found) = self.session_mut(session) {
            let owner = found.remote_overlays.slot_of_job(job).map(|slot| slot.owner);
            found.remote_overlays.update_page(job, |page| {
                page.hold.retried_on = owner.filter(|_| retries);
                page.hold.withdrawn = page.offer;
            });
        }
    }

    /// Records that a phone was handed the page under `job`.
    pub(crate) fn note_remote_page_on_phone(&mut self, session: Uuid, job: &str) {
        if let Some(found) = self.session_mut(session) {
            found
                .remote_overlays
                .update_page(job, |page| page.hold.comes_home = true);
        }
    }

    /// Moves the pages of `slots` ([`super::page_snapshot::own_page_slots`]) from `session`'s own slots into these
    /// parked ones; the pages moved.
    pub(crate) fn park_own_pages(&mut self, session: Uuid, slots: Vec<RemoteOverlaySlot>) -> Vec<Uuid> {
        let parked = self
            .session_mut(session)
            .map(|found| super::page_snapshot::park_own_pages(found, slots))
            .unwrap_or_default();
        if !parked.is_empty() {
            self.schedule_tree_changed();
        }
        parked
    }

    /// Moves the page under `job` into its slot of this machine's, which must be free, to load there anew (upstream's
    /// `mountRemotePageHere`); false when it cannot open there, and the page stays reserved.
    pub(crate) fn mount_remote_page(&mut self, session: Uuid, job: &str) -> bool {
        let Some((slot, page)) = self
            .session(session)
            .and_then(|found| found.remote_overlays.slot_of_job(job))
            .and_then(|slot| Some((slot.clone(), slot.page.clone()?)))
        else {
            return false;
        };
        let mut overlay = page.as_opened().into_owned();
        overlay.load_state = crate::html::HtmlLoadState::Loading;
        overlay.load_error = None;
        overlay.current = None;
        let size = super::OverlaySize {
            percent: slot.size_percent,
            points: slot.points,
        };
        let opened = self.open_html_overlay_sized(session, slot.pane, overlay, size, page.background_color.clone());
        if opened.is_err() {
            return false;
        }
        self.end_remote_page(session, job);
        if let Some(found) = self.session_mut(session) {
            found.remote_overlays.seq_floors.insert(job.to_owned(), page.last_seq);
            if page.effective_hidden() {
                found.set_overlay_hidden(true, slot.pane);
            }
        }
        true
    }

    /// Hands the parked page under `job` to viewer `owner` under a fresh claim `token`; `None`
    /// when no parked page is held there, else what follows its request.
    pub(crate) fn hand_on_remote_page(
        &mut self,
        session: Uuid,
        job: &str,
        owner: i64,
        token: String,
        claim_deadline: Instant,
    ) -> Option<HandedOn> {
        let found = self.session_mut(session)?;
        let slot = found
            .remote_overlays
            .slots
            .iter_mut()
            .find(|slot| slot.job == job && slot.page.as_ref().is_some_and(|page| page.parked))?;
        slot.owner = owner;
        let page = slot.page.as_mut()?;
        page.hold.handed_to(owner);
        let handed = match page.hand_on(token, claim_deadline) {
            Some(seq) => HandedOn::Hidden(seq),
            None => HandedOn::Shown,
        };
        self.schedule_tree_changed();
        Some(handed)
    }

    /// Sets the link grant and navigation of the page under `job` to those of `presented`, the page as its next holder
    /// is handed it under `offer`, so its channel serves it as that holder shows it.
    pub(crate) fn present_remote_page(
        &mut self,
        session: Uuid,
        job: &str,
        presented: &HtmlOverlay,
        offer: Option<i64>,
    ) {
        let present = |page: &mut RemotePage| {
            page.offer = offer;
            page.overlay.markdown_links.clone_from(&presented.markdown_links);
            page.overlay.flags.navigation = presented.flags.navigation;
        };
        self.session_mut(session)
            .and_then(|found| found.remote_overlays.update_page(job, present));
    }

    /// Records `hidden` on the parked page in `pane`'s slot, delivered when it is handed on; whether one is parked
    /// there.
    fn set_parked_page_hidden(&mut self, session: Uuid, pane: Option<OverlayPane>, hidden: bool) -> bool {
        let Some(parked) = self
            .session_mut(session)
            .and_then(|found| found.remote_overlays.slots.iter_mut().find(|slot| slot.pane == pane))
            .and_then(|slot| slot.page.as_mut())
            .filter(|page| page.parked)
        else {
            return false;
        };
        if parked.hidden != hidden {
            parked.hidden = hidden;
            self.schedule_tree_changed();
        }
        true
    }

    /// The presenter refused to show `job`: no surface was ever shown, so a `--wait` slot has nothing to hold it.
    /// Whether the session holds that job.
    pub fn reject_remote_overlay(&mut self, session: Uuid, job: &str) -> bool {
        let Some(found) = self.session_mut(session) else {
            return false;
        };
        if found.remote_overlays.slot_of_job(job).is_none() {
            return false;
        }
        self.tracking_remote_slots(session, |overlays| overlays.surface_gone(job));
        true
    }

    /// `pane` is gone here: its job is ended and its slot and result dropped, since nothing is left for a late outcome
    /// to describe (upstream's `dropRemoteOverlay`).
    pub(crate) fn drop_remote_overlay(&mut self, session: Uuid, pane: OverlayPane) {
        let job = self
            .session(session)
            .and_then(|found| found.remote_overlays.slot(Some(pane)))
            .map(|slot| slot.job.clone());
        if let Some(job) = job {
            self.close_remote_overlay(session, Some(pane));
            self.tracking_remote_slots(session, |overlays| overlays.remove(&job));
        }
        if let Some(found) = self.session_mut(session) {
            found.remote_overlays.clear_failure(Some(pane));
        }
    }

    /// Ends every overlay `session` handed out before it leaves the store, so an undo brings back no reservation.
    pub(crate) fn release_remote_overlays(&mut self, session: Uuid) {
        let panes: Vec<Option<OverlayPane>> = self
            .session(session)
            .map(|found| found.remote_overlays.slots().iter().map(|slot| slot.pane).collect())
            .unwrap_or_default();
        for pane in panes {
            self.close_remote_overlay(session, pane);
        }
        if let Some(found) = self.session_mut(session) {
            found.remote_overlays = RemoteOverlays::default();
        }
    }

    /// Runs `change` on session `session`'s remote overlays and invalidates the tree when it took or freed a slot
    /// (upstream's `trackingSlots`): not every call does, as a held `--wait` slot outlives its job and a slot can be
    /// gone already. `None` for an unknown session.
    fn tracking_remote_slots<R>(&mut self, session: Uuid, change: impl FnOnce(&mut RemoteOverlays) -> R) -> Option<R> {
        let found = self.session_mut(session)?;
        let jobs = |overlays: &RemoteOverlays| -> Vec<String> {
            overlays.slots().iter().map(|slot| slot.job.clone()).collect()
        };
        let before = jobs(&found.remote_overlays);
        let result = change(&mut found.remote_overlays);
        if jobs(&found.remote_overlays) != before {
            self.schedule_tree_changed();
        }
        Some(result)
    }

    /// Takes the remote overlay changes since the last take, in order.
    pub fn take_remote_overlay_changes(&mut self) -> Vec<RemoteOverlayChange> {
        std::mem::take(&mut self.remote_overlay_changes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slot(job: &str, pane: Option<OverlayPane>, wait: bool) -> RemoteOverlaySlot {
        RemoteOverlaySlot {
            points: crate::model::OverlayPointSize::default(),
            job: job.to_owned(),
            pane,
            owner: 1,
            size_percent: None,
            wait,
            ended: false,
            page: None,
            presenter_sized: false,
            request: None,
        }
    }

    #[test]
    fn a_waiting_slot_outlives_its_program_until_its_surface_goes() {
        let mut overlays = RemoteOverlays::default();
        overlays.reserve(slot("a", None, true));
        assert!(overlays.end("a").is_some());
        assert!(
            overlays.slot(None).is_some_and(|slot| slot.ended),
            "held for the surface"
        );
        overlays.surface_gone("a");
        assert!(overlays.slot(None).is_none());
        overlays.reserve(slot("b", None, true));
        overlays.surface_gone("b");
        assert!(overlays.slot(None).is_some(), "a running job keeps its slot");
        overlays.end("b");
        assert!(
            overlays.slot(None).is_none(),
            "freed when it ends, the surface already gone"
        );
        assert!(overlays.end("missing").is_none());
    }

    fn state(hidden: bool, applied_seq: i64) -> PresentationPageState {
        let shown = crate::remote::frames::PageShown {
            address: Some("/tmp/b.html".to_owned()),
            title: Some("B".to_owned()),
            load: crate::html::HtmlLoadState::Loaded,
            ..crate::remote::frames::PageShown::default()
        };
        PresentationPageState::new("p", shown, hidden, applied_seq)
    }

    /// Upstream's `RemotePage` sequencing: a pending request answers until a report echoes its number, and a report
    /// older than the request leaves it pending.
    #[test]
    fn a_page_goes_by_its_pending_request_until_the_presenter_echoes_it() {
        let overlay = HtmlOverlay::new(
            crate::html::HtmlSource::File {
                path: "/tmp/a.html".to_owned(),
                grant_root: None,
            },
            crate::html::HtmlPageFlags::default(),
        );
        let mut page = RemotePage::new(overlay, "t".to_owned(), Instant::now());
        assert!(!page.effective_hidden());
        assert_eq!(page.request(true), 1);
        assert!(page.effective_hidden(), "the request answers before any report");
        assert!(
            !page.apply(&state(false, 0)),
            "a stale report changes nothing it reported"
        );
        assert!(page.effective_hidden(), "and leaves the request pending");
        assert_eq!(
            page.overlay.current.as_ref().map(|current| current.page.as_str()),
            Some("/tmp/b.html")
        );
        assert!(page.apply(&state(true, 1)));
        assert!(page.effective_hidden() && page.hidden);
        assert_eq!(page.next_seq(), 2);
        assert!(
            page.apply(&state(false, 1)),
            "a hide or show made on the presenter is taken"
        );
        assert!(!page.effective_hidden());
    }

    #[test]
    fn slots_and_results_follow_swaps_and_promotions() {
        let mut overlays = RemoteOverlays::default();
        overlays.reserve(slot("l", Some(OverlayPane::Left), false));
        overlays.record_failure("canceled", Some(OverlayPane::Right));
        overlays.swap_panes();
        assert_eq!(
            overlays.slot(Some(OverlayPane::Right)).map(|slot| slot.job.as_str()),
            Some("l")
        );
        assert_eq!(overlays.failure(Some(OverlayPane::Left)), Some("canceled"));
        overlays.promote_right();
        assert_eq!(
            overlays.slot(Some(OverlayPane::Left)).map(|slot| slot.job.as_str()),
            Some("l")
        );
        assert_eq!(overlays.failure(Some(OverlayPane::Left)), None);
        overlays.record_failure("unknown", None);
        overlays.reserve(slot("n", None, false));
        assert_eq!(overlays.failure(None), None, "a new reservation starts a new result");
    }
}
