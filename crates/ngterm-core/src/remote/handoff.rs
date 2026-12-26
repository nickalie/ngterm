//! Work handed to the viewer presenting a session, on the origin: asks (upstream's `AppStore+RemoteAsk.swift` and
//! `ControlServer+Ask.swift`'s `presentAskRemotely`, `takeBackRemoteAsk`, `receivePresenterFrame`), program
//! overlays (`AppStore+RemoteOverlay.swift`, `ControlServer+OverlayJobs.swift`'s `openRemoteOverlay`) and status
//! sounds (`AppStore+Presentation.swift`'s `presentStatusSoundRemotely`), and, this build's addition, the web addresses
//! programs ask to open (`browser.open`), which a viewer opens in its own browser. Pages have a module of their own
//! ([`super::page`]); their slots share the program overlays' reservations, closes and presenter loss here.
//!
//! An ask or an overlay opened on a session that presents remotely ([`Core::presents_remotely`]: its target pane, or
//! its primary pane for session-wide work, follows a remote lead, or any session on a presenter-only origin such as
//! `ngterm-headless`) goes to the viewer leading that pane, else to the session's presenter ([`Core::remote_recipient`]),
//! and that viewer owns it: every follow-up goes to it, only its answer counts, and only its loss takes the work back.
//! The ask keeps the session's slot and its result here, marked remote, so every cancel and teardown path that ends an
//! ask ends it and tells its viewer; the overlay reserves its slot for a job that viewer's helper runs.

use ngterm_proto::{ControlAskOutcome, ControlAskResult, ControlResult};
use uuid::Uuid;

use super::frames::{
    Body, MAX_FRAME_BYTES, PresentationAsk, PresentationAskRef, PresentationOverlay, PresentationOverlayChange,
    PresentationPageAction, PresentationPane, PresentationSound,
};
use super::hub::{
    ASK_FORM_KIND, ASK_OTHER_KIND, ASKS_ONLY_KIND, HELD_KINDS, JOB_TOKEN_KIND, PENDING_SNAPSHOT_KIND, PresentationHub,
    Surface,
};
use super::presentation_status_pane;
use crate::Core;
use crate::commands::Outcome;
use crate::error::ControlError;
use crate::live::lead::LeadRole;
use crate::modal::AskOwner;
use crate::model::{
    AskAnchor, AskStyle, EndedAsk, OverlayPane, OverlayPointSize, OverlayProgram, OverlaySize, PendingAsk,
    RemoteOverlayChange, RemoteOverlayOutcome, RemoteOverlaySlot, Session, StatusPane,
};
use crate::overlay_capture::OverlayLaunchContext;
use crate::overlay_jobs::{OverlayJobFrame, OverlayJobOutcome, OverlayJobState};
use crate::pane_env::{self, SessionPane, uuid_string};

/// The reason an ask carries when its presenter was lost and this instance could not show it.
pub const PRESENTATION_LOST: &str = "presentation-lost";

/// The kind of work an origin hands to a viewer, which decides the viewers that can take it (upstream's `RemoteWork`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RemoteWork {
    /// An ask, and what goes the same way: a status sound, a web address.
    Ask,
    Overlay,
    Pick,
    /// An open page. The viewers that can show it are [`super::phone_page`]'s to say.
    Page,
}

/// What [`open_remote_overlay`] did with a request (upstream's `RemoteOverlayOpen`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RemoteOverlayOpen {
    /// The caller opens the overlay here.
    NotPresented,
    /// The slot holds an overlay, local or remote.
    SlotTaken,
    /// The session has no pane in the requested role.
    PaneMissing,
    /// The launch context is larger than the helper reads in one frame.
    TooLarge,
    Opened,
}

/// Result of resizing an origin's reserved slot (upstream's `RemoteOverlayResize`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RemoteOverlayResize {
    Sent,
    ViewerGone,
    NotFloating,
}

impl Core {
    /// Whether the pane `pane_identity` names, or the session's primary pane when `None`, follows a remote lead
    /// (upstream's `Session.followsRemotely`): the same pane whose leader the work is routed to.
    pub(super) fn follows_remotely(&self, session: &Session, pane_identity: Option<Uuid>) -> bool {
        self.live.leads.role(pane_identity.unwrap_or(session.pane_identity)) == Some(LeadRole::Follower)
    }

    /// Whether what opens in that place goes to a viewer (upstream's `presentsRemotely`): always on a presenter-only
    /// (headless) origin, which draws nothing itself, else only where [`Self::follows_remotely`].
    pub(crate) fn presents_remotely(&self, session: &Session, pane_identity: Option<Uuid>) -> bool {
        self.presenter_only() || self.follows_remotely(session, pane_identity)
    }

    /// The token of the viewer new `work` for the pane `pane_identity` names, or for the whole session when `None`, goes
    /// to (upstream's `remoteRecipient`): the viewer leading that pane (the primary one for session-wide work), else the
    /// presenter. `None` keeps it here or, on a headless origin, holds it for a viewer to come.
    pub(crate) fn remote_recipient(
        &self,
        session: &Session,
        pane_identity: Option<Uuid>,
        work: RemoteWork,
    ) -> Option<i64> {
        self.recipient(session, pane_identity, work, false)
    }

    // a viewer that cannot take this work is passed over: a desktop origin keeps the work, and a headless one gives it
    // to the next viewer that can take it
    fn recipient(&self, session: &Session, pane_identity: Option<Uuid>, work: RemoteWork, held: bool) -> Option<i64> {
        if !self.presents_remotely(session, pane_identity) {
            return None;
        }
        let (id, pane) = (session.id(), Some(pane_identity.unwrap_or(session.pane_identity)));
        let routed = self.remote.hub.route(id, pane)?;
        if self.takes(work, routed) {
            return Some(routed);
        }
        if !self.presenter_only() {
            return None;
        }
        self.remote.hub.route_among(id, pane, |owner| {
            self.takes_instead(work, owner) && (!held || self.takes_held(work, owner))
        })
    }

    /// The viewer newest leading `pane` that `work` already open moves to (upstream's `leadRecipient`); `None` when it
    /// stays where it is.
    pub(crate) fn lead_recipient(&self, session: Uuid, pane: Uuid, work: RemoteWork) -> Option<i64> {
        let hub = &self.remote.hub;
        let claimant = hub.lead_claimant(session, Some(pane))?;
        if self.takes(work, claimant) {
            return Some(claimant).filter(|owner| self.takes_held(work, *owner));
        }
        if !self.presenter_only() {
            return None;
        }
        hub.lead_claimant_among(session, Some(pane), |owner| {
            self.takes_instead(work, owner) && self.takes_held(work, owner)
        })
    }

    /// Whether `work` may go to viewer `owner` at all: one that lists [`ASKS_ONLY_KIND`] takes no overlay and no pick.
    fn takes(&self, work: RemoteWork, owner: i64) -> bool {
        matches!(work, RemoteWork::Ask | RemoteWork::Page) || !self.remote.hub.supports(ASKS_ONLY_KIND, owner)
    }

    fn takes_instead(&self, work: RemoteWork, owner: i64) -> bool {
        self.takes(work, owner) && (work != RemoteWork::Pick || self.remote.hub.supports("pick.request", owner))
    }

    fn takes_held(&self, work: RemoteWork, owner: i64) -> bool {
        match work {
            RemoteWork::Ask | RemoteWork::Page => self.takes_held_ask(owner),
            RemoteWork::Overlay | RemoteWork::Pick => self.takes_held_work(owner),
        }
    }

    /// Whether viewer `owner` can be handed an ask already open, which carries no job token (upstream's
    /// `takesHeldAsk`).
    pub(crate) fn takes_held_ask(&self, owner: i64) -> bool {
        self.remote.hub.supports(PENDING_SNAPSHOT_KIND, owner)
    }

    /// Whether viewer `owner` can be handed work already open, which reaches it in a pending batch and may carry a job
    /// token (upstream's `takesHeldWork`).
    pub(crate) fn takes_held_work(&self, owner: i64) -> bool {
        HELD_KINDS.iter().all(|kind| self.remote.hub.supports(kind, owner))
    }

    /// [`Self::remote_recipient`] for work shown on `surface` ([`PresentationHub::route_surface`]). A desktop origin
    /// keeps an overlay for a pane whose viewer takes only asks.
    pub(crate) fn surface_recipient(
        &self,
        surface: Surface,
        session: &Session,
        pane_identity: Option<Uuid>,
    ) -> Option<i64> {
        if !self.presents_remotely(session, pane_identity) {
            return None;
        }
        let (id, pane) = (session.id(), Some(pane_identity.unwrap_or(session.pane_identity)));
        let hub = &self.remote.hub;
        let kept = surface == Surface::Overlays
            && !self.presenter_only()
            && hub
                .route(id, pane)
                .is_some_and(|routed| !self.takes(RemoteWork::Overlay, routed));
        if kept {
            return None;
        }
        hub.route_surface(surface, id, pane)
    }

    /// The `tree` read-back of whether the primary or split pane `kind` names hands its next work to an attached viewer
    /// (upstream's `remotelyPresented`); `None` for any other surface and when it does not.
    pub(crate) fn remote_readback(&self, session: &Session, kind: &str) -> Option<bool> {
        let identity = match crate::zoom::ZoomSurface::from_control_name(kind).and_then(crate::zoom::ZoomSurface::pane)
        {
            Some(StatusPane::Left) => session.pane_identity,
            Some(StatusPane::Right) => session.split_pane_identity?,
            _ => return None,
        };
        self.remote_recipient(session, Some(identity), RemoteWork::Overlay)
            .map(|_| true)
    }

    /// [`Self::remote_recipient`] for `work` already open (upstream's `pendingRecipient`), `None` when that viewer takes
    /// no held work: an older one sees only what opens while it is connected.
    pub(crate) fn pending_recipient(
        &self,
        session: &Session,
        pane_identity: Option<Uuid>,
        work: RemoteWork,
    ) -> Option<i64> {
        self.recipient(session, pane_identity, work, true)
            .filter(|owner| self.takes_held(work, *owner))
    }

    /// Hands a status sound to the viewer leading the status pane instead of playing it here (upstream's
    /// `presentStatusSoundRemotely`): only while that pane (none or left the primary, right the split or the primary
    /// without one) presents remotely, a viewer takes it ([`Self::remote_recipient`]) and its hello listed `sound`. A
    /// scratch status stays here, as its pane has no daemon. False when the sound plays here.
    pub(crate) fn present_status_sound_remotely(
        &mut self,
        sound: PresentationSound,
        session: Uuid,
        pane: Option<StatusPane>,
    ) -> bool {
        let Some(found) = self.presented_session(session) else {
            return false;
        };
        let PresentationPane::Identity(identity) = presentation_status_pane(pane, found) else {
            return false;
        };
        let Some(owner) = self.remote_recipient(found, Some(identity), RemoteWork::Ask) else {
            return false;
        };
        self.remote.hub.send_to_owner(Body::Sound(sound), owner)
    }

    /// Hands a web address a program in `session` asked to open to the viewer leading the pane `pane_id` names (the
    /// primary pane when it names none of the session's; the whole session for the scratch pane), else the presenter
    /// ([`Self::remote_recipient`]), to open in that machine's browser: only while that pane presents remotely and that
    /// viewer's hello listed [`super::hub::URL_OPEN_KIND`], and [`super::hub::URL_OPEN_NAMES_KIND`] for a name under
    /// `localhost`. False when no viewer took it.
    pub(crate) fn present_url_remotely(&mut self, session: Uuid, pane_id: Option<&str>, url: &str) -> bool {
        let Some(found) = self.presented_session(session) else {
            return false;
        };
        let role = pane_id.and_then(|token| found.pane_role_for_pane_id(token));
        let identity = match presentation_status_pane(role, found) {
            PresentationPane::Identity(identity) => Some(identity),
            PresentationPane::Scratch => None,
        };
        let Some(owner) = self.remote_recipient(found, identity, RemoteWork::Ask) else {
            return false;
        };
        let reachable =
            !crate::html::is_localhost_name(url) || self.remote.hub.supports(super::hub::URL_OPEN_NAMES_KIND, owner);
        if !reachable {
            return false;
        }
        let open = Body::UrlOpen(super::frames::PresentationUrlOpen { url: url.to_owned() });
        self.remote.hub.send_to_owner(open, owner)
    }

    /// Tells the viewer of each ended ask to take its dialog down; an ask that never left this instance has none.
    pub(crate) fn dismiss_remote_asks(&mut self, ended: &[EndedAsk]) {
        for ask in ended {
            if let Some(owner) = ask.remote_owner {
                let dismiss = Body::AskDismiss(PresentationAskRef {
                    id: ask.id.clone(),
                    owner,
                    offer: None,
                });
                self.remote.hub.send_to_owner(dismiss, owner);
            }
        }
    }

    /// Takes back the ask viewer `owner` was presenting for `session`, after it went away or refused it (upstream's
    /// `takeBackRemoteAsk`); an ask another viewer holds stays with it. A terminal ask is drawn here from now on; a GUI
    /// one moves into its window's slot when its target is shown and the slot is free, and otherwise ends cancelled
    /// with `presentation-lost`. On a headless origin either waits, unpresented, for another viewer.
    pub(crate) fn take_back_remote_ask(&mut self, session: Uuid, owner: i64) {
        let Some(window) = self.library().window_holding_session(session) else {
            return;
        };
        let Some(id) = self
            .library()
            .store(window)
            .and_then(|store| store.session(session))
            .and_then(Session::ask)
            .filter(|pending| pending.remote_owner == Some(owner))
            .map(|pending| pending.ask.id.clone())
        else {
            return;
        };
        self.note_given_up(session, &id, owner);
        let Some(found) = self.library().store(window).and_then(|store| store.session(session)) else {
            return;
        };
        let Some(pending) = found.ask() else {
            return;
        };
        // a headless origin draws neither style: it holds the ask for the next presenter (upstream's
        // `returnAskToPending`)
        if pending.ask.style != AskStyle::Gui || self.presenter_only() {
            if let Some(store) = self.library_mut().store_mut(window) {
                store.take_session_ask_back(session, owner);
            }
            return;
        }
        let local = pending.ask.anchored(Some(AskAnchor {
            session,
            pane: found.ask_target_pane(),
            pane_identity: pending.pane_identity,
        }));
        let fits = self.gui_ask_fits(found, window);
        let moved = fits && self.modals.open_window_ask(window, local).is_ok();
        let Some(store) = self.library_mut().store_mut(window) else {
            return;
        };
        if moved {
            store.release_session_ask(session);
            self.modals.reassign_ask(&id, AskOwner::Window(window));
        } else {
            let lost = ControlAskResult {
                reason: Some(PRESENTATION_LOST.to_owned()),
                ..ControlAskResult::outcome(ControlAskOutcome::Cancelled)
            };
            store.resolve_session_ask(session, &id, lost);
        }
    }

    /// Whether a GUI ask anchored to `session` could be shown now, the rule `ask.open` applies: the session selected
    /// with no zoom and no dashboard over it, and a pane anchor laid out (upstream's `guiAskFits`).
    pub(super) fn gui_ask_fits(&self, session: &Session, window: Uuid) -> bool {
        let shown = self
            .library()
            .store(window)
            .is_some_and(|store| store.selected_session_id() == Some(session.id()))
            && self.zoom_target(window).is_none()
            && self.dashboard(window).is_none();
        if !shown {
            return false;
        }
        if session.ask().is_some_and(|pending| pending.pane_identity.is_none()) {
            return true;
        }
        session
            .ask_target_pane()
            .is_some_and(|pane| session.renders_overlay_pane(pane))
    }

    /// Upstream's `remoteOverlayOwnerLost`: the program overlays viewer `owner` showed lose their surface; a viewer
    /// still attached closes them too. A headless origin keeps the jobs nobody claimed for the next viewer (upstream's
    /// `withdrawRemoteOverlays`); a claimed or running job keeps its slot until its helper reports, and is never launched
    /// again. A job whose pane `owner` still leads stays with it.
    pub(crate) fn overlays_lost(&mut self, session: Uuid, owner: i64) {
        let kept = self.jobs_still_routed(Surface::Overlays, session, owner);
        let jobs = self
            .library_mut()
            .store_for_session_mut(session)
            .map(|store| store.remote_overlay_surfaces_gone(session, owner, &kept))
            .unwrap_or_default();
        for job in jobs {
            let close = Body::OverlayClose(PresentationOverlayChange::job(job.clone()));
            self.remote.hub.send_to_owner(close, owner);
            let unclaimed = self
                .jobs
                .jobs
                .job(&job)
                .is_some_and(|found| matches!(found.state, OverlayJobState::Unclaimed { .. }));
            // a headless origin has nowhere to draw it: an unclaimed job waits for the next viewer
            if unclaimed && !(self.presenter_only() && self.jobs.jobs.withdraw(&job)) {
                self.cancel_overlay_job(&job);
            }
        }
    }

    /// Applies what viewer `from` sent about work it was handed (upstream's `receivePresenterFrame`): an overlay or page
    /// report counts only from the viewer that owns what it names, or under the offer of a parked page.
    pub(crate) fn receive_presenter_frame(&mut self, session: Uuid, from: i64, body: Body) {
        if !self.sender_owns(session, from, &body) {
            return;
        }
        match body {
            Body::AskResolve(answer) => {
                if let Some(store) = self.library_mut().store_for_session_mut(session) {
                    store.resolve_remote_ask(session, &answer);
                }
            }
            Body::AskRejected(reference) => {
                let presenting = self.library().store_for_session(session).is_some_and(|store| {
                    store.is_presenting_remotely(session, &reference.id, reference.owner, reference.offer)
                });
                if presenting {
                    self.take_back_remote_ask(session, from);
                }
            }
            Body::PickResolve(answer) => self.resolve_remote_pick(session, &answer),
            Body::PickRejected(reference) => self.take_back_remote_pick(session, from, Some(&reference)),
            Body::OverlayRejected(change) => {
                let held = self
                    .library_mut()
                    .store_for_session_mut(session)
                    .is_some_and(|store| store.reject_remote_overlay(session, &change.job));
                if held {
                    self.jobs.jobs.finish(&change.job, OverlayJobOutcome::LaunchFailed);
                }
            }
            Body::OverlayClosed(change) => {
                if let Some(store) = self.library_mut().store_for_session_mut(session) {
                    store.remote_overlay_surface_closed(session, &change.job);
                }
            }
            Body::PageState(_) | Body::PageRejected(_) | Body::PageClosed(_) | Body::PageDetached(_) => {
                self.receive_remote_page_frame(session, from, &body);
            }
            Body::PageResult(result) => self.receive_remote_text_result(session, &result),
            Body::LinkClick(click) => self.receive_forwarded_click(session, from, &click),
            Body::StatusClear(clear) => self.apply_presenter_clear(session, clear),
            Body::StatusSeen(seen) => self.apply_presenter_seen(session, seen),
            Body::Rename(rename) => self.apply_presenter_rename(session, from, &rename),
            _ => {}
        }
        self.sync_modals();
    }

    /// Whether viewer `from` owns the overlay or page `body` answers for; every other frame passes, as the hub checked it
    /// or, for a page's own reports, as [`Core::receive_remote_page_frame`] does.
    fn sender_owns(&self, session: Uuid, from: i64, body: &Body) -> bool {
        let job = match body {
            Body::OverlayRejected(change) | Body::OverlayClosed(change) => &change.job,
            Body::PageResult(result) => &result.page,
            _ => return true,
        };
        self.presented_session(session)
            .and_then(|found| found.remote_overlays().slot_of_job(job))
            .is_some_and(|slot| slot.owner == from)
    }

    /// The remote overlays the model closed are taken down on their viewer and their jobs cancelled, and each job
    /// that ended records its outcome into its slot (upstream's `closeRemoteOverlay` hub half and `onFinished`). A
    /// page the model closed is taken down there too and its outcome dismissed unless it was answered, and a page
    /// visibility request the model numbered (hide or show) is sent here, and only here, while the page's slot is
    /// still held for that presenter. A parked page closing hands on the parked pages it held back.
    pub(crate) fn settle_remote_overlays(&mut self) {
        for change in self.library_mut().take_remote_overlay_changes() {
            match change {
                RemoteOverlayChange::Closed { job, owner, .. } => {
                    let body = Body::OverlayClose(PresentationOverlayChange::job(job.clone()));
                    self.remote.hub.send_to_owner(body, owner);
                    self.cancel_overlay_job(&job);
                }
                RemoteOverlayChange::PageClosed {
                    session,
                    page,
                    shown,
                    owner,
                } => {
                    self.close_remote_page(page, shown.then_some(owner));
                    if !shown {
                        // a parked pane page waiting for its pane may have held the pages after it back
                        self.hand_on_parked_pages(session);
                    }
                }
                RemoteOverlayChange::PageCommand { session, command } => self.deliver_page_command(session, command),
            }
        }
        for job in self.take_finished_overlay_jobs() {
            let OverlayJobState::Finished(outcome) = job.state else {
                continue;
            };
            let outcome = match outcome {
                OverlayJobOutcome::Exited(code) => RemoteOverlayOutcome::Exited(code),
                other => RemoteOverlayOutcome::Failed(other.failure_name().unwrap_or("unknown").to_owned()),
            };
            if let Some(store) = self.library_mut().store_for_session_mut(job.session) {
                store.finish_remote_overlay(job.session, &job.id, &outcome);
            }
        }
    }

    /// Resolves a session-wide remote resize against its stored axes, then sends the whole result
    /// (upstream's `resizeRemoteOverlay`). A stale presenter is refused before any state changes; a parked page only
    /// records the size it is handed on with.
    pub(crate) fn resize_remote_overlay(
        &mut self,
        session: Uuid,
        size_percent: Option<i64>,
        points: OverlayPointSize,
    ) -> Option<RemoteOverlayResize> {
        let slot = self
            .library()
            .store_for_session(session)
            .and_then(|store| store.session(session))
            .and_then(|found| found.remote_overlays().slot(None).cloned())?;
        let parked = slot.page.as_ref().is_some_and(|page| page.parked);
        if !parked && !self.remote.hub.is_connected(slot.owner) {
            return Some(RemoteOverlayResize::ViewerGone);
        }
        let (size, merged) = if let Some(percent) = size_percent {
            (Some(percent.clamp(1, 100)), points)
        } else if points.is_empty() {
            (None, OverlayPointSize::default())
        } else {
            let Some(percent) = slot.size_percent else {
                return Some(RemoteOverlayResize::NotFloating);
            };
            (Some(percent), slot.points.merging(points))
        };
        // a picture the presenter fitted keeps its fitted axes there: a point resize sends only its own axes to merge,
        // and any other resize replaces the size whole and ends that (upstream's `resizeRemoteOverlay`)
        let merge = slot.presenter_sized && size_percent.is_none() && !points.is_empty();
        if let Some(store) = self.library_mut().store_for_session_mut(session) {
            store.resize_remote_overlay(session, &slot.job, size, merged, merge);
        }
        if parked {
            return Some(RemoteOverlayResize::Sent);
        }
        let sent = self.presentable_points(slot.owner, if merge { points } else { merged });
        let delivered = if slot.page.is_some() {
            let size = OverlaySize {
                percent: size,
                points: sent,
            };
            self.send_remote_page_command(
                session,
                None,
                PresentationPageAction::Resize,
                size,
                merge.then_some(true),
            )
        } else {
            self.remote.hub.send_to_owner(
                Body::OverlayResize(PresentationOverlayChange {
                    job: slot.job,
                    size_percent: size,
                    width: sent.width,
                    height: sent.height,
                }),
                slot.owner,
            )
        };
        Some(if delivered {
            RemoteOverlayResize::Sent
        } else {
            RemoteOverlayResize::ViewerGone
        })
    }

    /// Older viewers receive the percent alone; requested axes stay in the origin's slot.
    pub(super) fn presentable_points(&self, owner: i64, points: OverlayPointSize) -> OverlayPointSize {
        if self.remote.hub.supports(super::hub::OVERLAY_POINTS_KIND, owner) {
            points
        } else {
            OverlayPointSize::default()
        }
    }
}

/// The placement of an ask handed over: the pane only has to exist, since nothing is drawn here and the viewer refuses
/// one it cannot show.
pub(crate) struct AskPlacement<'a> {
    pub pane: Option<OverlayPane>,
    pub pane_id: Option<&'a str>,
    pub invalid_pane: &'a str,
}

/// Hands a session-associated ask to the viewer it routes to (upstream's `presentAskRemotely`), or returns `None` for
/// the caller to handle it here. `follow` raises nothing, as nothing is shown here.
pub(crate) fn present_ask_remotely(
    core: &mut Core,
    ask: &PendingAsk,
    window: Uuid,
    session: Uuid,
    placement: &AskPlacement<'_>,
) -> Option<Outcome> {
    if core.remote.hub.subscriber_count(session) == 0 {
        return None;
    }
    let found = core.library().store(window).and_then(|store| store.session(session))?;
    let resolved = match crate::commands::hud::resolve_pane_placement(
        found,
        placement.pane,
        placement.pane_id,
        false,
        placement.invalid_pane,
    ) {
        Ok(resolved) => resolved,
        Err(error) => return Some(Err(error)),
    };
    let identity = resolved.map(|(identity, _)| identity);
    let owner = core.remote_recipient(found, identity, RemoteWork::Ask)?;
    let mut request = PresentationAsk::new(ask, identity.map(PresentationPane::Identity), owner);
    if !presenter_can_show(&core.remote.hub, &request, owner) {
        return None;
    }
    request.offer = core.remote.hub.new_offer(owner);
    let store = core.library_mut().store_mut(window)?;
    if !store.open_session_ask_owned(session, ask.clone(), identity, Some(owner)) {
        return Some(Err(ControlError::rejected("ask already pending")));
    }
    store.hand_session_ask_over(session, owner, request.offer);
    core.modals
        .register_ask(ask.id.clone(), AskOwner::Session { session, window });
    core.remote.hub.send_to_owner(Body::AskRequest(request), owner);
    core.run_hub_events();
    Some(Ok(ControlResult {
        id: Some(ask.id.clone()),
        pane: resolved.map(|(_, pane)| pane.wire_name().to_owned()),
        ..ControlResult::default()
    }))
}

/// Whether viewer `owner` can show `request` as the origin means it (upstream's gate in `presentAskRemotely`): a form
/// or a cancel role needs a viewer listing `ask.form` and a request whose frames fit, and a choice list's free-form row
/// needs `ask.other` too. Otherwise the ask stays here.
pub(super) fn presenter_can_show(hub: &PresentationHub, request: &PresentationAsk, owner: i64) -> bool {
    if request.needs_form_support() && !(hub.supports(ASK_FORM_KIND, owner) && request.fits_frames()) {
        return false;
    }
    !request.needs_other_support() || hub.supports(ASK_OTHER_KIND, owner)
}

/// A program overlay to hand over: what `session.overlay.open` asked for.
pub(crate) struct RemoteProgram<'a> {
    pub pane: Option<OverlayPane>,
    pub program: &'a OverlayProgram,
    pub follow: bool,
}

/// Hands an overlay to the viewer it routes to (upstream's `openRemoteOverlay`, both halves): registers the job,
/// reserves the slot so no second overlay opens there, and asks that viewer to show it. Nothing is mounted here, so the
/// session stays uncovered. The launch context is built as a local overlay's would be. A headless origin with no viewer
/// to take it holds the job, unpresented, for the next one ([`Core::offer_held_jobs`]).
pub(crate) fn open_remote_overlay(
    core: &mut Core,
    window: Uuid,
    session: Uuid,
    request: &RemoteProgram<'_>,
) -> RemoteOverlayOpen {
    let pane = request.pane;
    let Some(found) = core.library().store(window).and_then(|store| store.session(session)) else {
        return RemoteOverlayOpen::NotPresented;
    };
    if found.remote_overlays().slot(pane).is_some() || found.local_overlay_holds(pane) {
        return RemoteOverlayOpen::SlotTaken;
    }
    let identity = match pane {
        None => None,
        Some(OverlayPane::Left) => Some(found.pane_identity),
        Some(OverlayPane::Right) => match found.split_pane_identity {
            Some(identity) => Some(identity),
            None => return RemoteOverlayOpen::PaneMissing,
        },
    };
    let recipient = core.surface_recipient(Surface::Overlays, found, identity);
    if recipient.is_none() && !(core.presenter_only() && core.presents_remotely(found, identity)) {
        return RemoteOverlayOpen::NotPresented;
    }
    let context = launch_context(core, window, found, request.program);
    let fits = OverlayJobFrame::Context {
        context: context.clone(),
    }
    .line()
    .is_ok_and(|line| line.len() <= MAX_FRAME_BYTES);
    if !fits {
        return RemoteOverlayOpen::TooLarge;
    }
    let hud = found.overlay.hud_active();
    let owner = recipient.unwrap_or_default();
    let Some(store) = core.library_mut().store_mut(window) else {
        return RemoteOverlayOpen::NotPresented;
    };
    // a HUD yields the session-wide slot to a program, as it does to a local one
    if pane.is_none() && hud {
        store.close_hud(session);
    }
    let (job, token) = register_remote_job(core, session, pane, recipient, context);
    let size = (request.program.size_percent)
        .filter(|_| pane.is_none())
        .map(|percent| percent.clamp(1, 100));
    let points = if size.is_some() {
        request.program.points
    } else {
        OverlayPointSize::default()
    };
    let held = PresentationOverlay {
        width: points.width,
        height: points.height,
        job: job.clone(),
        pane: identity.map(PresentationPane::Identity),
        size_percent: size,
        background_color: request.program.background_color.clone(),
        follow: request.follow,
        wait: request.program.wait,
        token: None,
    };
    if let Some(store) = core.library_mut().store_mut(window) {
        store.reserve_remote_overlay(
            session,
            RemoteOverlaySlot {
                points,
                job,
                pane,
                owner,
                size_percent: size,
                wait: request.program.wait,
                ended: false,
                page: None,
                presenter_sized: false,
                request: Some(held.clone()),
            },
        );
    }
    if recipient.is_some() {
        send_remote_overlay(core, owner, points, held, token);
        core.run_hub_events();
    }
    RemoteOverlayOpen::Opened
}

/// Asks viewer `owner` to show `held` at the size it can draw, with its offer token.
fn send_remote_overlay(
    core: &mut Core,
    owner: i64,
    points: OverlayPointSize,
    held: PresentationOverlay,
    token: Option<String>,
) {
    let sent = core.presentable_points(owner, points);
    let overlay = PresentationOverlay {
        width: sent.width,
        height: sent.height,
        token,
        ..held
    };
    core.remote.hub.send_to_owner(Body::OverlayRequest(overlay), owner);
}

/// Registers the job of a remote overlay: one handed to viewer `recipient` under its token, with an offer token when
/// it lists [`JOB_TOKEN_KIND`]; an unpresented one held for the next viewer.
fn register_remote_job(
    core: &mut Core,
    session: Uuid,
    pane: Option<OverlayPane>,
    recipient: Option<i64>,
    context: OverlayLaunchContext,
) -> (String, Option<String>) {
    let Some(owner) = recipient else {
        return (core.jobs.jobs.register_unpresented(session, pane, context), None);
    };
    let token = core
        .remote
        .hub
        .supports(JOB_TOKEN_KIND, owner)
        .then(|| uuid_string(Uuid::new_v4()));
    let job = core.jobs.jobs.register(session, pane, owner, context, token.clone());
    core.arm_job_launch_expiry();
    (job, token)
}

impl Core {
    /// Hands each program a headless origin holds for `session` to the viewer it routes to, under a fresh offer token
    /// (upstream's `offerPendingOverlay`): only to one listing [`HELD_KINDS`], which passes the token to the job's
    /// helper. Each job's launch window starts here.
    pub(crate) fn offer_held_jobs(&mut self, session: Uuid) {
        let held: Vec<(RemoteOverlaySlot, PresentationOverlay, Option<i64>)> = self
            .presented_session(session)
            .map(|found| {
                found
                    .remote_overlays()
                    .slots()
                    .iter()
                    .filter_map(|slot| {
                        let request = slot.request.clone()?;
                        let identity = match request.pane {
                            Some(PresentationPane::Identity(identity)) => Some(identity),
                            _ => None,
                        };
                        let owner = self
                            .surface_recipient(Surface::Overlays, found, identity)
                            .filter(|owner| self.takes_held_work(*owner));
                        Some((slot.clone(), request, owner))
                    })
                    .collect()
            })
            .unwrap_or_default();
        for (slot, request, owner) in held {
            let Some(owner) = owner else {
                continue;
            };
            let (job, size_percent, points) = (slot.job, slot.size_percent, slot.points);
            let token = uuid_string(Uuid::new_v4());
            if !self.jobs.jobs.offer(&job, owner, Some(token.clone())) {
                continue;
            }
            if let Some(store) = self.library_mut().store_for_session_mut(session) {
                store.offer_remote_overlay(session, &job, owner, request.wait);
            }
            let sent = self.presentable_points(owner, points);
            let overlay = PresentationOverlay {
                size_percent,
                width: sent.width,
                height: sent.height,
                token: Some(token),
                ..request
            };
            self.remote.hub.send_to_owner(Body::OverlayRequest(overlay), owner);
            self.arm_job_launch_expiry();
        }
    }
}

/// What the program starts with on this instance, the same identities a local overlay gets.
fn launch_context(core: &Core, window: Uuid, session: &Session, program: &OverlayProgram) -> OverlayLaunchContext {
    let workspace = core
        .library()
        .store(window)
        .and_then(|store| store.workspace_for_session(session.id()))
        .map(crate::model::Workspace::id);
    let socket = core.child_socket();
    let environment = pane_env::session(&SessionPane {
        session: session.id(),
        window: Some(window),
        workspace,
        socket_path: &socket,
        program_version: &core.version().app.version,
        pane: None,
        pane_token: None,
    });
    let home = core.library().home();
    let cwd = program
        .cwd
        .clone()
        .unwrap_or_else(|| session.local_working_directory(session.effective_cwd(), home));
    OverlayLaunchContext::new(&program.command, &cwd, environment)
}
