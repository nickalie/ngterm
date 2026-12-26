//! Pages on a phone, on the origin (upstream's page arms of `AppStore+OpenWork.swift` and `AppStore+PageMove.swift`,
//! #1215). A phone, a viewer that lists [`ASKS_ONLY_KIND`], takes the pages that its page kinds show while it leads
//! their pane, also a page that was open before.
//!
//! A page moves by the park and the hand-on of [`super::page`], not as upstream's second offer beside the page shown
//! before: the cover of the phone's lead is over that page already. It leaves its place only when the phone can get it
//! at once, by the same check that the hand-on makes. A page that the phone refuses or cannot show goes to another
//! viewer on a headless origin and into its slot here on a desktop. A page that left its slot here, or that a phone
//! held, comes back into that slot when this machine leads the pane again, also from a desktop viewer that got it
//! later, and a desktop viewer that refuses it counts as a phone that does. A page that only desktop viewers held keeps
//! the rules of [`super::page`].

use std::collections::{HashMap, HashSet};

use uuid::Uuid;

use super::hub::{ASKS_ONLY_KIND, PAGE_LINKS_KIND, Surface};
use super::page::{PageNeeds, page_ready, presenter_builds, shows_pages, slot_identity, unreachable_loopback};
use crate::Core;
use crate::html::HtmlOverlay;
use crate::live::lead::LeadRole;
use crate::model::{OverlayPane, RemoteOverlaySlot, Session, SessionContent, own_page_slots};

/// The sessions with a page that comes home or that a phone passed on, and the viewers that did not take a page.
#[derive(Debug, Default)]
pub(super) struct PhonePages {
    sessions: HashSet<Uuid>,
    /// By page and viewer, the place of the viewer's lead report when it refused the page: a newer report asks again
    /// (upstream's `PageRefusal`).
    refused: HashMap<(Uuid, i64), u64>,
}

impl PhonePages {
    pub(super) fn sessions(&self) -> Vec<Uuid> {
        self.sessions.iter().copied().collect()
    }
}

/// What the loss of a page's connection means for the page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PageLoss {
    /// The page waits for the next viewer.
    Parks,
    /// The phone that lost it gets it one more time.
    Retries,
    /// The phone lost it again before it loaded.
    Ends,
    /// The same for a page that was open before the phone got it: it stays open and goes where it can be shown.
    GoesBack,
}

impl Core {
    fn is_phone(&self, owner: i64) -> bool {
        self.remote.hub.supports(ASKS_ONLY_KIND, owner)
    }

    pub(super) fn can_show_page(&self, owner: i64, needs: PageNeeds<'_>) -> bool {
        shows_pages(self, owner)
            && presenter_builds(self, owner, needs)
            && !unreachable_loopback(self, owner, needs.source)
    }

    fn has_refused(&self, owner: i64, page: Uuid) -> bool {
        let refusal = self.remote.phone_pages.refused.get(&(page, owner));
        refusal.is_some_and(|led_at| *led_at == self.remote.hub.led_at(owner))
    }

    fn takes_page(&self, owner: i64, page: &HtmlOverlay) -> bool {
        !self.has_refused(owner, page.id) && self.can_show_page(owner, PageNeeds::of(page))
    }

    /// Whether the page `opened` goes past viewer `owner`: it refused the page, or it is a phone that cannot show it.
    fn passes_over(&self, owner: i64, opened: &HtmlOverlay) -> bool {
        self.has_refused(owner, opened.id) || (self.is_phone(owner) && !self.takes_page(owner, opened))
    }

    /// The viewer that a page with `needs` for `pane` of `session` goes to: the one its pane routes to. A phone that
    /// cannot show it, or a viewer that refused the page `opened`, is passed over: a desktop keeps the page, and a
    /// headless origin gives it to the next viewer that takes it.
    pub(super) fn page_route(
        &self,
        session: Uuid,
        pane: Uuid,
        needs: PageNeeds<'_>,
        opened: Option<&HtmlOverlay>,
    ) -> Option<i64> {
        let hub = &self.remote.hub;
        let routed = hub.route_surface(Surface::Pages, session, Some(pane))?;
        let takes = |owner: i64| match opened {
            Some(opened) => self.takes_page(owner, opened),
            None => self.can_show_page(owner, needs),
        };
        let passed_over = match opened {
            Some(opened) => self.passes_over(routed, opened),
            None => self.is_phone(routed) && !takes(routed),
        };
        if !passed_over {
            return Some(routed);
        }
        if !self.presenter_only() {
            return None;
        }
        hub.route_among(session, Some(pane), takes).or_else(|| {
            hub.surface_holder(Surface::Pages, session)
                .map(super::hub::SubscriberId::generation)
                .filter(|owner| takes(*owner))
        })
    }

    /// Whether a new page for the pane `identity` names waits here for a viewer that can show it: on a headless origin,
    /// when its pane routes to a phone that cannot (upstream holds each page without a viewer there).
    pub(super) fn holds_new_page(&self, session: &Session, identity: Option<Uuid>) -> bool {
        let pane = identity.unwrap_or(session.pane_identity);
        let routed = self.remote.hub.route(session.id(), Some(pane));
        self.presenter_only() && routed.is_some_and(|owner| self.is_phone(owner))
    }

    /// Whether viewer `owner` keeps the page `opened` of `pane`, which it shows, when it lost the session's pages: the
    /// page still routes to it, or to a viewer that is passed over.
    pub(super) fn page_stays_with(&self, session: Uuid, pane: Uuid, opened: &HtmlOverlay, owner: i64) -> bool {
        let hub = &self.remote.hub;
        match self.page_route(session, pane, PageNeeds::of(opened), Some(opened)) {
            Some(next) => next == owner,
            None => hub.is_connected(owner) && hub.route_surface(Surface::Pages, session, Some(pane)).is_some(),
        }
    }

    /// The page in `session` was handed to viewer `owner`.
    pub(super) fn note_page_holder(&mut self, session: Uuid, job: &str, owner: i64) {
        if !self.is_phone(owner) {
            return;
        }
        if let Some(store) = self.library_mut().store_for_session_mut(session) {
            store.note_remote_page_on_phone(session, job);
        }
        self.remote.phone_pages.sessions.insert(session);
    }

    /// Moves `session`'s pages to the phone that leads their pane, and away from a phone that leads it no more
    /// (upstream's `placePages`, for phones only).
    pub(super) fn place_phone_pages(&mut self, session: Uuid) {
        let refused = &mut self.remote.phone_pages.refused;
        let hub = &self.remote.hub;
        refused.retain(|(_, owner), _| hub.is_connected(*owner));
        self.release_moving_pages(session);
        // taken out first: the hand-on adds the session again when a viewer cannot be sent a page
        if !self.remote.phone_pages.sessions.remove(&session) {
            return;
        }
        self.bring_pages_home(session);
        self.hand_on_parked_pages(session);
        let waits = self.presented_session(session).is_some_and(|found| {
            let mut pages = found
                .remote_overlays()
                .slots()
                .iter()
                .filter_map(|slot| slot.page.as_ref());
            pages.any(|page| page.hold.comes_home)
        });
        if waits {
            self.remote.phone_pages.sessions.insert(session);
        }
    }

    /// The viewer newest leading `pane` while the pane follows a remote lead.
    fn page_leader(&self, session: &Session, pane: Option<Uuid>) -> Option<i64> {
        let pane = pane.unwrap_or(session.pane_identity);
        if !self.presents_remotely(session, Some(pane)) {
            return None;
        }
        self.remote.hub.lead_claimant(session.id(), Some(pane))
    }

    /// The viewer that the page in `slot`, shown there or in a slot here, moves to: the one that leads its pane, when
    /// that one or the holder is a phone.
    fn page_moves_to(&self, session: &Session, slot: &RemoteOverlaySlot) -> Option<i64> {
        let next = self.page_leader(session, slot_identity(session, slot.pane).ok()?)?;
        let opened = slot.page.as_ref()?.as_opened();
        let moves = if self.is_phone(next) {
            opened.markdown_links.is_none() || self.remote.hub.supports(PAGE_LINKS_KIND, next)
        } else {
            self.is_phone(slot.owner)
        };
        (moves && self.takes_page(next, &opened) && next != slot.owner && page_ready(session, slot)).then_some(next)
    }

    /// Parks each page that moves to another viewer, one of the two a phone, for the hand-on that follows. A page that
    /// this viewer cannot be sent stays where it is.
    fn release_moving_pages(&mut self, session: Uuid) {
        let Some(found) = self.presented_session(session) else {
            return;
        };
        let shown = found.remote_overlays().slots().iter();
        let mut slots: Vec<RemoteOverlaySlot> = shown.filter(|slot| self.page_shown_by_owner(slot)).cloned().collect();
        if !self.presenter_only() && found.content() != SessionContent::Page {
            slots.extend(own_page_slots(found));
        }
        let (mut own, mut left, mut refused) = (Vec::new(), Vec::new(), Vec::new());
        for mut slot in slots {
            let Some(next) = self.page_moves_to(found, &slot) else {
                continue;
            };
            self.read_page_pixels(&mut slot);
            let sendable = self.page_hand_over(found, &slot, next).is_some();
            let Some(page) = &mut slot.page else {
                continue;
            };
            if !sendable {
                refused.push((page.overlay.id, next));
            } else if slot.owner == 0 {
                page.hold.comes_home = true;
                own.push(slot);
            } else {
                left.push((page.overlay.id, slot.job, slot.owner));
            }
        }
        for (page, next) in refused {
            self.note_page_refusal(page, next);
        }
        if own.is_empty() && left.is_empty() {
            return;
        }
        self.remote.phone_pages.sessions.insert(session);
        for (page, job, owner) in left {
            self.release_page(session, &job, page);
            self.remote.hub.drop_page_replica(job, owner);
        }
        let store = self.library_mut().store_for_session_mut(session);
        for page in store
            .map(|store| store.park_own_pages(session, own))
            .unwrap_or_default()
        {
            self.page_left_for_viewer(page);
        }
    }

    /// Mounts here the pages that come home and that this machine shows now: its own pane leads, or the viewer that
    /// leads the pane is passed over for the parked page.
    fn bring_pages_home(&mut self, session: Uuid) {
        let web_views = self
            .html_host()
            .is_some_and(|host| host.web_views_unavailable().is_none());
        if self.presenter_only() || !web_views {
            return;
        }
        let Some(found) = self.presented_session(session) else {
            return;
        };
        let home: Vec<(String, Uuid, i64)> = found
            .remote_overlays()
            .slots()
            .iter()
            .filter(|slot| slot_free_here(found, slot.pane))
            .filter_map(|slot| {
                let page = slot.page.as_ref().filter(|page| page.hold.comes_home)?;
                let identity = slot_identity(found, slot.pane).ok()?;
                let role = self.live.leads.role(identity.unwrap_or(found.pane_identity));
                let passed_over = page.parked
                    && self
                        .page_leader(found, identity)
                        .is_some_and(|next| self.passes_over(next, &page.as_opened()));
                (role == Some(LeadRole::Leader) || passed_over).then(|| (slot.job.clone(), page.overlay.id, slot.owner))
            })
            .collect();
        for (job, page, owner) in home {
            let shown = self.remote_page_place(page).is_some();
            let mounted = self
                .library_mut()
                .store_for_session_mut(session)
                .is_some_and(|store| store.mount_remote_page(session, &job));
            if !mounted {
                continue;
            }
            self.page_came_home(page);
            if shown {
                self.remote.hub.drop_page_replica(job, owner);
            }
            self.shut_page_serve_channel(page);
        }
    }

    /// Viewer `owner` cannot be sent parked page `page`: a phone counts as one that refused it, and the next pass
    /// places the page elsewhere.
    pub(super) fn page_not_sendable(&mut self, session: Uuid, page: Uuid, owner: i64) {
        if self.is_phone(owner) {
            self.note_page_refusal(page, owner);
            self.remote.phone_pages.sessions.insert(session);
            self.remote.open_work.schedule(session);
        }
    }

    fn note_page_refusal(&mut self, page: Uuid, owner: i64) {
        let led_at = self.remote.hub.led_at(owner);
        self.remote.phone_pages.refused.insert((page, owner), led_at);
    }

    /// Viewer `from` refused page `job`, which comes home and was open before `from` got it, or which the phone `from`
    /// lost one time: the page stays open and goes where it can be shown (upstream's refusal of a candidate and of a
    /// `recovered` page). False when the refusal ends the page.
    pub(super) fn keep_refused_page(&mut self, session: Uuid, job: &str, from: i64) -> bool {
        let page = self
            .presented_session(session)
            .and_then(|found| found.remote_overlays().slot_of_job(job))
            .filter(|slot| slot.owner == from)
            .and_then(|slot| slot.page.as_ref())
            .filter(|page| !page.parked && page.hold.comes_home)
            .filter(|page| page.hold.arriving || page.hold.retried_on == Some(from))
            .map(|page| page.overlay.id);
        let Some(page) = page else {
            return false;
        };
        self.note_page_refusal(page, from);
        self.release_page(session, job, page);
        true
    }

    /// Parks page `job` for any viewer, the one that showed it included, and asks for the pass that places it.
    fn release_page(&mut self, session: Uuid, job: &str, page: Uuid) {
        let parked = self
            .library_mut()
            .store_for_session_mut(session)
            .is_some_and(|store| store.release_remote_page(session, job));
        if parked {
            self.shut_page_serve_channel(page);
            self.remote.open_work.schedule(session);
        }
    }

    /// What follows when the viewer that shows page `job` lost its connection (upstream's `remotePageLost`): a phone gets
    /// the page again, but one that it loses again before it loaded ends, or goes back when it was open before.
    fn page_loss(&self, session: Uuid, job: &str) -> PageLoss {
        let slot = self
            .presented_session(session)
            .and_then(|found| found.remote_overlays().slot_of_job(job))
            .filter(|slot| self.page_shown_by_owner(slot) && self.is_phone(slot.owner));
        let Some((owner, page)) = slot.and_then(|slot| Some((slot.owner, slot.page.as_ref()?))) else {
            return PageLoss::Parks;
        };
        if page.offer.is_none() {
            PageLoss::Parks
        } else if page.hold.retried_on != Some(owner) {
            PageLoss::Retries
        } else if page.hold.arriving {
            PageLoss::GoesBack
        } else {
            PageLoss::Ends
        }
    }

    /// Takes page `page`, reserved under `job`, from viewer `owner`, which lost its connection ([`PageLoss`]).
    pub(super) fn lose_page(&mut self, session: Uuid, job: &str, page: Uuid, owner: i64) {
        let loss = self.page_loss(session, job);
        match loss {
            PageLoss::Parks => {
                let store = self.library_mut().store_for_session_mut(session);
                if store.is_some_and(|store| store.park_remote_page(session, job)) {
                    self.shut_page_serve_channel(page);
                }
            }
            PageLoss::Retries | PageLoss::GoesBack => {
                let retries = loss == PageLoss::Retries;
                if !retries {
                    self.note_page_refusal(page, owner);
                }
                if let Some(store) = self.library_mut().store_for_session_mut(session) {
                    store.note_remote_page_loss(session, job, retries);
                }
                self.release_page(session, job, page);
            }
            PageLoss::Ends => self.end_reported_page(session, job, false),
        }
    }

    /// Names in `tree` the phone that holds each slot of a viewer's (upstream's `remoteOverlayNodes`).
    pub(crate) fn project_overlay_devices(&self, tree: &mut ngterm_proto::ControlTree) {
        let nodes = tree.workspaces.iter_mut().flat_map(|workspace| &mut workspace.sessions);
        for node in nodes {
            let Some(overlays) = node.remote_overlays.as_mut() else {
                continue;
            };
            let Some(found) = super::frames::parse_uuid(&node.id).and_then(|id| self.presented_session(id)) else {
                continue;
            };
            for (overlay, slot) in overlays.iter_mut().zip(found.remote_overlays().slots()) {
                let parked = slot.page.as_ref().is_some_and(|page| page.parked);
                let device = self.remote.hub.device(slot.owner).filter(|_| !parked);
                overlay.device = device.map(|device| device.wire_name().to_owned());
            }
        }
    }
}

fn slot_free_here(session: &Session, pane: Option<OverlayPane>) -> bool {
    !session.local_overlay_holds(pane) && pane.is_none_or(|pane| session.renders_overlay_pane(pane))
}
