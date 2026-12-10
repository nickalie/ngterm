//! The files the origin offers for a viewer's `open` rules (upstream's `SnapshotServe.swift`): a forwarded click that
//! carries an id and selectors, from a viewer listing [`LINK_SNAPSHOT_KIND`], whose resolved file a selector takes and
//! whose size fits the cap of the page it would open as, is answered with a one-time `link.snapshot` claim on that
//! file in place of a page ([`super::link_click`]). The claim rides `session.overlay.page.serve` but takes no part in
//! page ownership: no reservation, reoffer or page loss. Its channel serves one read of the offered name
//! ([`super::page_serve`]'s snapshot mode). Offers and claims expire [`PAGE_CLAIM_WINDOW`] after the offer, on this
//! machine's clock.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use uuid::Uuid;

use super::PAGE_CLAIM_WINDOW;
use super::frames::{Body, PresentationLinkSnapshot};
use super::hub::LINK_SNAPSHOT_KIND;
use super::page_serve::{PageChannel, PageServeStream, SnapshotServing};
use super::presentation_link::PresentationLinkClick;
use crate::Core;
use crate::keymap::OpenerSelector;
use crate::link_policy::{self, ClickIntent, ClickSource, Route};

/// A clicked file an `open` selector took, checked and measured on the origin (upstream's `SnapshotCandidate`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SnapshotCandidate {
    pub(crate) file: PathBuf,
    pub(crate) name: String,
    pub(crate) size: u64,
}

impl SnapshotCandidate {
    /// The file `route` names when one of `selectors` takes its name and it is a regular file within the cap of the
    /// page it would open as; `None` sends the click on to its page. It reads nothing but the descriptor.
    pub(crate) fn find(route: &Route, selectors: &[OpenerSelector]) -> Option<Self> {
        if selectors.is_empty() {
            return None;
        }
        let file = link_policy::opener_file(route, ClickSource::Detected, ClickIntent::Normal)?;
        let name = file.file_name()?.to_str()?.to_owned();
        if !selectors.iter().any(|selector| selector.matches(&name)) {
            return None;
        }
        let cap = link_policy::preview_bytes(&name)?;
        let (_, size) = crate::bounded_file::checked(file, cap).ok()?;
        Some(Self {
            file: file.to_path_buf(),
            name,
            size: size as u64,
        })
    }
}

#[derive(Debug, Clone)]
struct Offer {
    file: PathBuf,
    name: String,
    size: u64,
    created: Instant,
}

/// The offers made, the claims answered and not adopted yet, and the channels serving them (upstream's
/// `SnapshotOfferBook`).
#[derive(Debug, Default)]
pub(crate) struct SnapshotOffers {
    offers: HashMap<String, Offer>,
    claimed: HashMap<Uuid, Offer>,
    streams: HashMap<Uuid, Arc<PageServeStream>>,
}

impl SnapshotOffers {
    /// Registers `candidate` and returns the token that claims it.
    fn offer(&mut self, candidate: SnapshotCandidate, now: Instant) -> String {
        self.prune(now);
        let token = crate::pane_env::uuid_string(Uuid::new_v4());
        self.offers.insert(
            token.clone(),
            Offer {
                file: candidate.file,
                name: candidate.name,
                size: candidate.size,
                created: now,
            },
        );
        token
    }

    /// Admits `token` once within the claim window of its offer; the id names the claim to adopt.
    fn claim(&mut self, token: &str, now: Instant) -> Option<Uuid> {
        self.prune(now);
        let offer = self.offers.remove(token)?;
        let claim = Uuid::new_v4();
        self.claimed.insert(claim, offer);
        Some(claim)
    }

    /// The file claim `claim` serves, taken once.
    pub(super) fn take_claim(&mut self, claim: Uuid) -> Option<SnapshotServing> {
        let offer = self.claimed.remove(&claim)?;
        Some(SnapshotServing::new(offer.file, offer.name, offer.size))
    }

    fn prune(&mut self, now: Instant) {
        let live = |offer: &Offer| now.saturating_duration_since(offer.created) <= PAGE_CLAIM_WINDOW;
        self.offers.retain(|_, offer| live(offer));
        self.claimed.retain(|_, offer| live(offer));
    }

    /// Whether nothing is offered, claimed or served.
    #[cfg(test)]
    pub(crate) fn is_idle(&self) -> bool {
        self.offers.is_empty() && self.claimed.is_empty() && self.streams.is_empty()
    }
}

impl Core {
    /// The selectors forwarded click `click` from viewer `from` asks a snapshot for, empty unless that viewer listed
    /// [`LINK_SNAPSHOT_KIND`] (upstream's `snapshotSelectors`): a viewer that cannot take a snapshot would lose the
    /// click to one.
    pub(super) fn snapshot_selectors(&self, click: &PresentationLinkClick, from: i64) -> Vec<OpenerSelector> {
        if self.remote.hub.supports(LINK_SNAPSHOT_KIND, from) {
            click.selectors()
        } else {
            Vec::new()
        }
    }

    /// Answers click `click` from viewer `from` with a one-time claim on `candidate` (upstream's `offerSnapshot`).
    pub(super) fn offer_snapshot(&mut self, candidate: SnapshotCandidate, click: Uuid, from: i64) {
        let (name, size) = (candidate.name.clone(), candidate.size);
        let token = self.remote.page_serve.snapshots.offer(candidate, Instant::now());
        let size = i64::try_from(size).unwrap_or(i64::MAX);
        let snapshot = PresentationLinkSnapshot {
            click,
            token,
            name,
            size,
        };
        self.remote.hub.send_to_owner(Body::LinkSnapshot(snapshot), from);
    }

    /// Claims the offered file `token` names, at `now`: the claim the connection is then adopted under, `None` for a
    /// token this machine offered no file under or one past its window.
    pub(crate) fn claim_snapshot(&mut self, token: &str, now: Instant) -> Option<Uuid> {
        self.remote.page_serve.snapshots.claim(token, now)
    }

    /// Takes over claim `claim`'s connection as a snapshot channel, serving `serving`; `None` for a channel that
    /// cannot start.
    pub(super) fn adopt_snapshot_stream(
        &mut self,
        claim: Uuid,
        serving: SnapshotServing,
        channel: Arc<dyn PageChannel>,
    ) -> Option<Arc<PageServeStream>> {
        match PageServeStream::start_snapshot(claim, serving, channel) {
            Ok(stream) => {
                let streams = &mut self.remote.page_serve.snapshots.streams;
                streams.insert(claim, Arc::clone(&stream));
                Some(stream)
            }
            Err(error) => {
                tracing::error!(%error, "a snapshot's channel could not start");
                None
            }
        }
    }

    /// A snapshot channel closed: it is forgotten.
    pub(super) fn snapshot_stream_closed(&mut self, stream: &Arc<PageServeStream>) {
        let streams = &mut self.remote.page_serve.snapshots.streams;
        if streams
            .get(&stream.page())
            .is_some_and(|held| Arc::ptr_eq(held, stream))
        {
            streams.remove(&stream.page());
        }
    }
}

#[cfg(test)]
#[path = "snapshot_offer_tests.rs"]
mod tests;
