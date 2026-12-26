//! Pages on a phone, on the origin (upstream's page arms of `AppStore+OpenWork.swift` and `AppStore+PageMove.swift`,
//! #1215). A phone, a viewer that lists [`ASKS_ONLY_KIND`], takes the pages that its page kinds show while it leads
//! their pane, also a page that was open before.
//!
//! A page moves by the park and the hand-on of [`super::page`], not as upstream's second offer beside the page shown
//! before: the cover of the phone's lead is over that page already. A page that the phone refuses or cannot show goes to
//! another viewer on a headless origin and into its slot here on a desktop. A page that a phone held comes back into its
//! slot here when this machine shows the pane again. A page of a desktop viewer keeps the rules of [`super::page`].

use std::collections::{HashMap, HashSet};

use uuid::Uuid;

use super::hub::{ASKS_ONLY_KIND, Surface};
use super::page::{PageNeeds, presentation_source, presenter_builds, shows_pages, slot_identity, unreachable_loopback};
use crate::Core;
use crate::html::{HtmlOverlay, HtmlSource};
use crate::model::{OverlayPane, Session, SessionContent};

/// The sessions with a page that a phone holds or held, and the pages that a phone did not take.
#[derive(Debug, Default)]
pub(super) struct PhonePages {
    sessions: HashSet<Uuid>,
    /// By page, the phone and the place of its lead report then: a newer report asks again (upstream's `PageRefusal`).
    refused: HashMap<Uuid, (i64, u64)>,
}

impl PhonePages {
    pub(super) fn sessions(&self) -> Vec<Uuid> {
        self.sessions.iter().copied().collect()
    }
}

/// What the loss of a page's connection means for the page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PageLoss {
    /// The page waits for the next viewer.
    Parks,
    /// The phone that lost it gets it one more time.
    Retries,
    /// The phone lost it again before it loaded.
    Ends,
}

impl Core {
    fn is_phone(&self, owner: i64) -> bool {
        self.remote.hub.supports(ASKS_ONLY_KIND, owner)
    }

    fn can_show_page(&self, owner: i64, needs: PageNeeds<'_>) -> bool {
        shows_pages(self, owner)
            && presenter_builds(self, owner, needs)
            && !unreachable_loopback(self, owner, needs.source)
    }

    fn phone_takes(&self, phone: i64, page: &HtmlOverlay) -> bool {
        let refused = self
            .remote
            .phone_pages
            .refused
            .get(&page.id)
            .is_some_and(|refusal| *refusal == (phone, self.remote.hub.led_at(phone)));
        !refused && self.can_show_page(phone, PageNeeds::of(page))
    }

    /// The viewer that a page with `needs` for `pane` of `session` goes to: the one its pane routes to. A phone that
    /// cannot show it, or does not take the page `opened`, is passed over: a desktop keeps the page, and a headless
    /// origin gives it to the next viewer that can show it.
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
            Some(opened) if self.is_phone(owner) => self.phone_takes(owner, opened),
            _ => self.can_show_page(owner, needs),
        };
        if !self.is_phone(routed) || takes(routed) {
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

    /// The page in `session` was handed to viewer `owner`.
    pub(super) fn note_page_holder(&mut self, session: Uuid, job: &str, owner: i64) {
        let phone = self.is_phone(owner);
        if let Some(store) = self.library_mut().store_for_session_mut(session) {
            store.set_remote_page_on_phone(session, job, phone);
        }
        if phone {
            self.remote.phone_pages.sessions.insert(session);
        }
    }

    /// Moves `session`'s pages to the phone that leads their pane, and away from a phone that leads it no more
    /// (upstream's `placePages`, for phones only).
    pub(super) fn place_phone_pages(&mut self, session: Uuid) {
        let refused = &mut self.remote.phone_pages.refused;
        let hub = &self.remote.hub;
        refused.retain(|_, (phone, _)| hub.is_connected(*phone));
        self.move_shown_pages(session);
        let moved = self.move_local_pages(session);
        if !self.remote.phone_pages.sessions.contains(&session) && moved.is_empty() {
            return;
        }
        self.bring_phone_pages_home(session, &[]);
        self.hand_on_parked_pages(session);
        self.bring_phone_pages_home(session, &moved);
        let held = self.presented_session(session).is_some_and(|found| {
            let slots = found.remote_overlays().slots();
            slots
                .iter()
                .any(|slot| slot.page.as_ref().is_some_and(|page| page.hold.on_phone))
        });
        if !held {
            self.remote.phone_pages.sessions.remove(&session);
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

    /// Parks each page that a connected viewer shows and that belongs on another one, when one of the two is a phone.
    fn move_shown_pages(&mut self, session: Uuid) {
        let Some(found) = self.presented_session(session) else {
            return;
        };
        let leaving: Vec<Uuid> = found
            .remote_overlays()
            .slots()
            .iter()
            .filter(|slot| self.page_shown_by_owner(slot))
            .filter_map(|slot| {
                let page = slot.page.as_ref()?;
                let next = self.page_leader(found, slot_identity(found, slot.pane).ok()?)?;
                let opened = page.as_opened();
                let moves = next != slot.owner
                    && if self.is_phone(next) {
                        self.phone_takes(next, &opened)
                    } else {
                        page.hold.on_phone && self.can_show_page(next, PageNeeds::of(&opened))
                    };
                moves.then_some(page.overlay.id)
            })
            .collect();
        if !leaving.is_empty() {
            self.remote.phone_pages.sessions.insert(session);
        }
        for page in leaving {
            self.park_remote_page_anywhere_as(page, PageLoss::Parks);
        }
    }

    /// Parks each page in a slot of this machine's that the phone leading its pane takes; the pages parked now.
    fn move_local_pages(&mut self, session: Uuid) -> Vec<Uuid> {
        if self.presenter_only() {
            return Vec::new();
        }
        let Some(found) = self
            .presented_session(session)
            .filter(|found| found.content() != SessionContent::Page)
        else {
            return Vec::new();
        };
        let leaving: Vec<Uuid> = found
            .html_overlays()
            .into_iter()
            .filter(|(pane, page)| page.persisted() && pane.is_none_or(|pane| found.renders_overlay_pane(pane)))
            .filter(|(pane, page)| {
                slot_identity(found, *pane)
                    .ok()
                    .and_then(|identity| self.page_leader(found, identity))
                    .is_some_and(|next| self.is_phone(next) && self.phone_takes(next, page))
            })
            .filter(|(_, page)| self.travels_now(&page.source))
            .map(|(_, page)| page.id)
            .collect();
        if leaving.is_empty() {
            return leaving;
        }
        let parked = self
            .library_mut()
            .store_for_session_mut(session)
            .map(|store| store.park_own_pages(session, &leaving))
            .unwrap_or_default();
        for page in &parked {
            self.page_left_for_viewer(*page);
        }
        parked
    }

    fn travels_now(&self, source: &HtmlSource) -> bool {
        let pixels = match source {
            HtmlSource::Image { path } => self.probe_image_pixels(path),
            _ => None,
        };
        presentation_source(source, pixels).is_some()
    }

    /// Mounts here the pages that a phone held and that this machine shows now: its own pane presents, or the phone that
    /// leads the pane does not take the page. Of the `moved` pages, one that is still parked was not taken.
    fn bring_phone_pages_home(&mut self, session: Uuid, moved: &[Uuid]) {
        let web_views = self
            .html_host()
            .is_some_and(|host| host.web_views_unavailable().is_none());
        if self.presenter_only() || !web_views {
            return;
        }
        let Some(found) = self.presented_session(session) else {
            return;
        };
        let mut home: Vec<(String, Uuid, Option<i64>)> = Vec::new();
        let mut untaken: Vec<(Uuid, i64)> = Vec::new();
        for slot in found.remote_overlays().slots() {
            let Some(page) = &slot.page else {
                continue;
            };
            let id = page.overlay.id;
            let stranded = page.parked && moved.contains(&id);
            let Ok(identity) = slot_identity(found, slot.pane) else {
                continue;
            };
            if !(page.hold.on_phone || stranded) || !slot_free_here(found, slot.pane) {
                continue;
            }
            let leader = self.page_leader(found, identity);
            let passed_over = page.parked
                && leader.is_some_and(|next| self.is_phone(next) && !self.phone_takes(next, &page.as_opened()));
            if !self.presents_remotely(found, identity) || passed_over || stranded {
                home.push((slot.job.clone(), id, (!page.parked).then_some(slot.owner)));
                untaken.extend(leader.filter(|_| stranded).map(|next| (id, next)));
            }
        }
        for (page, phone) in untaken {
            self.note_page_refusal(page, phone);
        }
        for (job, page, shown_on) in home {
            let mounted = self
                .library_mut()
                .store_for_session_mut(session)
                .is_some_and(|store| store.mount_remote_page(session, &job));
            if !mounted {
                continue;
            }
            self.page_came_home(page);
            if let Some(owner) = shown_on {
                self.remote.hub.drop_page_replica(job, owner);
            }
            self.shut_page_serve_channel(page);
        }
    }

    fn note_page_refusal(&mut self, page: Uuid, phone: i64) {
        let refusal = (phone, self.remote.hub.led_at(phone));
        self.remote.phone_pages.refused.insert(page, refusal);
    }

    /// Phone `from` refused page `job`, which was open before it got it: the page stays open and goes where it can be
    /// shown (upstream's refusal of a candidate and of a `recovered` page). False when the refusal ends the page.
    pub(super) fn keep_page_refused_by_phone(&mut self, session: Uuid, job: &str, from: i64) -> bool {
        let page = self
            .presented_session(session)
            .and_then(|found| found.remote_overlays().slot_of_job(job))
            .filter(|slot| slot.owner == from && self.is_phone(from))
            .and_then(|slot| slot.page.as_ref())
            .filter(|page| page.hold.moved && !page.parked)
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
    /// the page again, but a page that it loses again before it loaded ends.
    pub(super) fn page_loss(&self, session: Uuid, job: &str) -> PageLoss {
        let slot = self
            .presented_session(session)
            .and_then(|found| found.remote_overlays().slot_of_job(job))
            .filter(|slot| self.page_shown_by_owner(slot) && self.is_phone(slot.owner));
        let Some((owner, page)) = slot.and_then(|slot| Some((slot.owner, slot.page.as_ref()?))) else {
            return PageLoss::Parks;
        };
        if page.offer.is_none() {
            PageLoss::Parks
        } else if page.hold.loaded || page.hold.retried_on != Some(owner) {
            PageLoss::Retries
        } else {
            PageLoss::Ends
        }
    }

    /// Gives page `job` back to the phone that lost it, by the next pass.
    pub(super) fn retry_page(&mut self, session: Uuid, job: &str) {
        let page = self.library_mut().store_for_session_mut(session).and_then(|store| {
            store.note_remote_page_retry(session, job);
            let slot = store.session(session)?.remote_overlays().slot_of_job(job)?;
            slot.page.as_ref().map(|page| page.overlay.id)
        });
        if let Some(page) = page {
            self.release_page(session, job, page);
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
