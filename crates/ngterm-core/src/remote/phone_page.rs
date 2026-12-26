//! Pages on a phone, on the origin (upstream's page arms of `AppStore+OpenWork.swift` and `AppStore+PageMove.swift`,
//! #1215). A phone, a viewer that lists [`ASKS_ONLY_KIND`], takes the pages that its page kinds show while it leads
//! their pane, also a page that was open before.
//!
//! One function, [`Core::page_place`], says where a page belongs, from the pane leads and from the page's record: its
//! `PageHold` and the viewers that refused it. Each pass applies it to each page of a session. A page moves by the park
//! and the hand-on of [`super::page`], not as upstream's second offer beside the page shown before: the cover of the
//! phone's lead is over that page already. It leaves its place only when the next viewer can get it at once, and a viewer
//! that cannot be sent it counts as one that refused it.
//!
//! A page that comes home, because it left its slot here or a phone held it, goes back into that slot when this machine
//! leads the pane, and when the viewer that leads the pane is passed over for it. A page that only desktop viewers held
//! keeps the rules of [`super::page`].

use std::collections::HashMap;

use uuid::Uuid;

use super::handoff::RemoteWork;
use super::hub::{ASKS_ONLY_KIND, PAGE_LINKS_KIND, Surface};
use super::open_work::WorkPlace;
use super::page::{PageNeeds, page_ready, presenter_builds, shows_pages, slot_identity, unreachable_loopback};
use crate::Core;
use crate::html::HtmlOverlay;
use crate::model::{AppStore, OverlayPane, RemoteOverlaySlot, Session, SessionContent, own_page_slots};

/// By page and viewer, the place of the viewer's lead report when it refused the page: a newer report asks again
/// (upstream's `PageRefusal`).
pub(super) type PageRefusals = HashMap<(Uuid, i64), u64>;

impl Core {
    pub(super) fn is_phone(&self, owner: i64) -> bool {
        self.remote.hub.supports(ASKS_ONLY_KIND, owner)
    }

    pub(super) fn can_show_page(&self, owner: i64, needs: PageNeeds<'_>) -> bool {
        shows_pages(self, owner)
            && presenter_builds(self, owner, needs)
            && !unreachable_loopback(self, owner, needs.source)
    }

    fn has_refused(&self, owner: i64, needs: PageNeeds<'_>) -> bool {
        let refusal = needs
            .opened
            .and_then(|page| self.remote.page_refusals.get(&(page, owner)));
        refusal.is_some_and(|led_at| *led_at == self.remote.hub.led_at(owner))
    }

    /// Whether a page goes past viewer `owner`: it refused the page, or it is a phone that cannot show it.
    fn passes_over(&self, owner: i64, needs: PageNeeds<'_>) -> bool {
        self.has_refused(owner, needs) || (self.is_phone(owner) && !self.can_show_page(owner, needs))
    }

    /// The viewer that a page with `needs` for `pane` of `session` goes to: the one its pane routes to. When that one is
    /// passed over, a desktop keeps the page, and a headless origin gives it to the next viewer that takes it.
    pub(super) fn page_route(&self, session: Uuid, pane: Uuid, needs: PageNeeds<'_>) -> Option<i64> {
        let hub = &self.remote.hub;
        let routed = hub.route_surface(Surface::Pages, session, Some(pane))?;
        if !self.passes_over(routed, needs) {
            return Some(routed);
        }
        if !self.presenter_only() {
            return None;
        }
        let takes = |owner: i64| !self.has_refused(owner, needs) && self.can_show_page(owner, needs);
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
        match self.page_route(session, pane, PageNeeds::of(opened)) {
            Some(next) => next == owner,
            None => hub.is_connected(owner) && hub.route_surface(Surface::Pages, session, Some(pane)).is_some(),
        }
    }

    /// The sessions with a page that comes home, which can do so also after the last viewer left.
    pub(super) fn sessions_with_homing_pages(&self) -> Vec<Uuid> {
        let library = self.library();
        let stores = library
            .open_ids()
            .into_iter()
            .filter_map(|window| library.store(window));
        let homing = stores
            .flat_map(AppStore::sessions)
            .filter(|session| has_homing_page(session));
        homing.map(Session::id).collect()
    }

    /// Where the page in `slot`, a viewer's slot or one here, belongs now (upstream's `place` for a page); `None` leaves
    /// it where it is. It goes to the viewer that leads its pane when that one or the holder is a phone, and a parked
    /// page to a viewer only by [`Core::hand_on_parked_pages`].
    fn page_place(&self, session: &Session, slot: &RemoteOverlaySlot) -> Option<WorkPlace> {
        let page = slot.page.as_ref()?;
        let opened = page.as_opened();
        let needs = PageNeeds::of(&opened);
        let home = (page.hold.comes_home && self.shows_page_here(session, slot.pane)).then_some(WorkPlace::Origin);
        let next = match self.work_place(session, slot_identity(session, slot.pane).ok()?, RemoteWork::Page)? {
            WorkPlace::Origin => return home,
            WorkPlace::Viewer(next) => next,
        };
        if self.passes_over(next, needs) {
            return home.filter(|_| page.parked);
        }
        let moves = if self.is_phone(next) {
            opened.markdown_links.is_none() || self.remote.hub.supports(PAGE_LINKS_KIND, next)
        } else {
            self.is_phone(slot.owner)
        };
        let shown = session.remote_overlays().slot_of_job(&slot.job).is_none() || self.page_shown_by_owner(slot);
        let ready = shown && next != slot.owner && page_ready(session, slot) && self.can_show_page(next, needs);
        (moves && ready).then_some(WorkPlace::Viewer(next))
    }

    fn shows_page_here(&self, session: &Session, pane: Option<OverlayPane>) -> bool {
        !self.presenter_only()
            && self
                .html_host()
                .is_some_and(|host| host.web_views_unavailable().is_none())
            && !session.local_overlay_holds(pane)
            && pane.is_none_or(|pane| session.renders_overlay_pane(pane))
    }

    /// Moves each page of `session` to where it belongs now (upstream's `placePages`, for the pages that a phone takes or
    /// held).
    pub(super) fn place_phone_pages(&mut self, session: Uuid) {
        let hub = &self.remote.hub;
        let refusals = &mut self.remote.page_refusals;
        refusals.retain(|(_, owner), _| hub.is_connected(*owner));
        let Some(found) = self.presented_session(session) else {
            return;
        };
        let mut slots = found.remote_overlays().slots().to_vec();
        if !self.presenter_only() && found.content() != SessionContent::Page {
            slots.extend(own_page_slots(found));
        }
        for slot in slots {
            match self
                .presented_session(session)
                .and_then(|found| self.page_place(found, &slot))
            {
                Some(WorkPlace::Origin) => self.mount_page_here(session, slot),
                Some(WorkPlace::Viewer(next)) => self.free_page_for(session, slot, next),
                None => {}
            }
        }
        if self.presented_session(session).is_some_and(has_homing_page) {
            self.hand_on_parked_pages(session);
        }
    }

    /// Parks the page in `slot`, shown by its viewer or in a slot here, for the hand-on to viewer `next`. A page that
    /// this viewer cannot be sent stays where it is.
    fn free_page_for(&mut self, session: Uuid, mut slot: RemoteOverlaySlot, next: i64) {
        self.read_page_pixels(&mut slot);
        let sendable = self
            .presented_session(session)
            .is_some_and(|found| self.page_hand_over(found, &slot, next).is_some());
        let Some(page) = &mut slot.page else {
            return;
        };
        let id = page.overlay.id;
        if !sendable {
            self.note_page_refusal(id, next);
        } else if slot.owner != 0 {
            self.release_page(session, &slot.job, id, false);
            self.remote.hub.drop_page_replica(slot.job, slot.owner);
        } else {
            page.hold.comes_home = true;
            if let Some(store) = self.library_mut().store_for_session_mut(session) {
                store.park_own_page(session, slot);
            }
            self.page_left_for_viewer(id);
        }
    }

    /// Moves the page in `slot`, a viewer's slot, into its slot here.
    fn mount_page_here(&mut self, session: Uuid, slot: RemoteOverlaySlot) {
        let shown = self.page_shown_by_owner(&slot);
        let store = self.library_mut().store_for_session_mut(session);
        let mounted = store.is_some_and(|store| store.mount_remote_page(session, &slot.job));
        if let Some(page) = slot.page.filter(|_| mounted) {
            self.page_came_home(page.overlay.id);
            if shown {
                self.remote.hub.drop_page_replica(slot.job, slot.owner);
            }
            self.shut_page_serve_channel(page.overlay.id);
        }
    }

    pub(super) fn note_page_refusal(&mut self, page: Uuid, owner: i64) {
        let led_at = self.remote.hub.led_at(owner);
        self.remote.page_refusals.insert((page, owner), led_at);
    }

    /// Viewer `from` refused page `job`, which comes home and was open before `from` got it, or which the phone `from`
    /// lost one time: the page stays open and goes where it can be shown (upstream's refusal of a candidate and, on a
    /// desktop origin only, of a `recovered` page). False when the refusal ends the page.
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
        self.release_page(session, job, page, false);
        true
    }

    /// Takes page `page`, reserved under `job`, from viewer `owner`, which lost its connection (upstream's
    /// `remotePageLost`). The page waits for the next viewer, but a phone gets it one more time. When the phone loses it
    /// again before it loaded, the page ends, or counts as refused when it was open before the phone got it.
    pub(super) fn lose_page(&mut self, session: Uuid, job: &str, page: Uuid, owner: i64) {
        let on_phone = self
            .presented_session(session)
            .and_then(|found| found.remote_overlays().slot_of_job(job))
            .filter(|slot| self.page_shown_by_owner(slot) && self.is_phone(slot.owner))
            .and_then(|slot| slot.page.as_ref())
            .filter(|held| held.offer.is_some())
            .map(|held| held.hold);
        let Some(hold) = on_phone else {
            let store = self.library_mut().store_for_session_mut(session);
            if store.is_some_and(|store| store.park_remote_page(session, job)) {
                self.shut_page_serve_channel(page);
            }
            return;
        };
        if hold.retried_on == Some(owner) {
            if !hold.arriving {
                self.end_reported_page(session, job, false);
                return;
            }
            self.note_page_refusal(page, owner);
        }
        self.release_page(session, job, page, true);
    }

    /// Parks page `job` for any viewer, also for the one that showed it, and asks for the pass that places it. `lost`:
    /// that viewer lost its connection.
    fn release_page(&mut self, session: Uuid, job: &str, page: Uuid, lost: bool) {
        let store = self.library_mut().store_for_session_mut(session);
        if store.is_some_and(|store| store.release_remote_page(session, job, lost)) {
            self.shut_page_serve_channel(page);
            self.remote.open_work.schedule(session);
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

fn has_homing_page(session: &Session) -> bool {
    let mut pages = session
        .remote_overlays()
        .slots()
        .iter()
        .filter_map(|slot| slot.page.as_ref());
    pages.any(|page| page.hold.comes_home)
}
