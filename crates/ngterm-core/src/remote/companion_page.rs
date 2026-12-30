//! Serving this machine's page companions to the machines viewing their parents (upstream's
//! `ControlServer+CompanionPage.swift`).
//!
//! `session.companion.page.attach` hands out one attachment of a page companion: the page and a single-use token its
//! `session.overlay.page.serve` claims within [`PAGE_CLAIM_WINDOW`]. Each claim is its own channel
//! ([`super::page_serve`]), and ending one ends nothing else: the page belongs to this machine until it closes here,
//! which ends every channel and token serving it. A soft-closed page still serves, so undo brings it back with its
//! viewers attached.
//!
//! A headless origin also tells the viewer showing a parent's pages about each page companion created under it
//! ([`Core::hand_companion_page_to_viewer`]), which attaches it as `live attach` would.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use uuid::Uuid;

use super::frames::{Body, PresentationCompanion, PresentationPage, PresentationPageSource};
use super::hub::Surface;
use super::page::{PAGE_CLAIM_WINDOW, RemotePagePlace, presentation_source};
use super::page_serve::PageServeStream;
use crate::Core;
use crate::html::{self, HtmlOverlay, HtmlSource};
use crate::model::SessionContent;
use crate::pane_env::uuid_string;

/// Upstream's refusal of an attach of anything but a page companion.
const NOT_A_PAGE_SESSION: &str = "not a page session";
/// Upstream's refusal of a page on this machine's loopback, which the other machine would never reach.
pub(super) const LOOPBACK_PAGE: &str = "a page on this machine's loopback cannot be shown on another machine";
/// Upstream's refusal of a saved page this build could not read (`PageAttachmentBook.offer`).
const UNREADABLE_PAGE: &str = "an unreadable saved page cannot be shown on another machine";
/// Upstream's refusal of an accepting page to a viewer that did not say it shows one (`acceptRefusal`).
const ACCEPT_PAGE: &str = "this page takes dropped files, which needs a newer ngterm on the machine showing it";
/// The refusal of a page row whose text or document the other machine would build from fetched bytes.
pub(super) const CONTENT_PAGE: &str = "a text or document page cannot be shown on another machine";
/// [`LOOPBACK_PAGE`] in the words of an agterm origin and of an older ngterm.
pub(super) const LOOPBACK_PAGE_ELSEWHERE: &str = "a page on this Mac's loopback cannot be shown on another Mac";
/// [`CONTENT_PAGE`] in the words of an agterm origin and of an older ngterm.
pub(super) const CONTENT_PAGE_ELSEWHERE: [&str; 2] = [
    "a text or document page cannot be shown on another Mac",
    "a markdown, text or document page cannot be shown on another Mac",
];

/// One attachment of a page companion handed out and not claimed yet (upstream's `CompanionPageToken`).
#[derive(Debug, Clone, Copy)]
struct CompanionPageToken {
    session: Uuid,
    page: Uuid,
    deadline: Instant,
}

/// The page companion one claimed attachment serves; `claim` keys its channel (upstream's `CompanionPageServing`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompanionPageServing {
    pub claim: Uuid,
    pub session: Uuid,
    pub page: Uuid,
}

/// The attachments handed out, claimed and adopted (upstream's `companionPageTokens`, `pendingCompanionClaims` and
/// `companionPageStreams`).
#[derive(Debug, Default)]
pub(crate) struct CompanionPageRuntime {
    tokens: HashMap<String, CompanionPageToken>,
    claims: HashMap<Uuid, CompanionPageServing>,
    pub(super) streams: HashMap<Uuid, Arc<PageServeStream>>,
}

impl CompanionPageRuntime {
    /// Takes the claim answered `ok` under id `claim`, for its adoption.
    pub(super) fn take_claim(&mut self, claim: Uuid) -> Option<CompanionPageServing> {
        self.claims.remove(&claim)
    }
}

impl Core {
    /// `session.companion.page.attach` on session `session` (upstream's `attachCompanionPage`): a token for one claim
    /// of the page's channel, and the page as the other machine shows it. A page that accepts files goes only to a
    /// machine that says it shows one (`accepts_files`).
    ///
    /// # Errors
    ///
    /// The refusal: `session` is not a page companion, its saved page could not be read, its page is one the other
    /// machine would build (text, a PDF file or a clicked document), its page is on this machine's loopback,
    /// or it accepts files and the other machine did not say that it shows such a page.
    pub(crate) fn attach_companion_page(
        &mut self,
        session: Uuid,
        accepts_files: bool,
        now: Instant,
    ) -> Result<PresentationPage, &'static str> {
        let found = self
            .library()
            .store_for_session(session)
            .and_then(|store| store.session(session))
            .filter(|row| row.content() == SessionContent::Page);
        let (overlay, background) = found
            .and_then(|row| Some((row.overlay.page()?.clone(), row.overlay.background_color.clone())))
            .ok_or(NOT_A_PAGE_SESSION)?;
        if matches!(overlay.source, HtmlSource::Unreadable { .. }) {
            return Err(UNREADABLE_PAGE);
        }
        // an image travels only with its probed size, which a page companion never has
        let source = presentation_source(&overlay.source, None).ok_or(NOT_A_PAGE_SESSION)?;
        let markdown = matches!(source, PresentationPageSource::Markdown { .. });
        if source.is_content() && !markdown {
            return Err(CONTENT_PAGE);
        }
        if let HtmlSource::Url(url) = &overlay.source
            && html::names_loopback(url.as_str())
        {
            return Err(LOOPBACK_PAGE);
        }
        if overlay.flags.accept_files && !accepts_files {
            return Err(ACCEPT_PAGE);
        }
        let page = PresentationPage {
            width: None,
            height: None,
            page: uuid_string(overlay.id),
            token: uuid_string(Uuid::new_v4()),
            source,
            identity: overlay.identity(),
            chromeless: overlay.flags.chromeless,
            javascript: overlay.flags.javascript,
            navigation: overlay.flags.navigation,
            browse: overlay.flags.browse,
            persistent: overlay.flags.persistent,
            background_color: background,
            pane: None,
            size_percent: None,
            follow: false,
            markdown_links: overlay.markdown_links.clone(),
            text_log: None,
            text_seed: None,
            offer: None,
            accept_files: overlay.flags.accept_files.then_some(true),
        };
        let companions = &mut self.remote.page_serve.companions;
        companions.tokens.retain(|_, token| token.deadline >= now);
        companions.tokens.insert(
            page.token.clone(),
            CompanionPageToken {
                session,
                page: overlay.id,
                deadline: now + PAGE_CLAIM_WINDOW,
            },
        );
        Ok(page)
    }

    /// Admits a page companion's token once (upstream's `claimCompanionPage`): `None` for a token that is not one,
    /// else the claim's id, or `Err` for a token past its deadline or whose page is gone.
    pub(crate) fn claim_companion_page(&mut self, token: &str, now: Instant) -> Option<Result<Uuid, ()>> {
        let entry = self.remote.page_serve.companions.tokens.remove(token)?;
        if now > entry.deadline || self.served_companion_page(entry.session, entry.page).is_none() {
            return Some(Err(()));
        }
        let claim = Uuid::new_v4();
        self.remote.page_serve.companions.claims.insert(
            claim,
            CompanionPageServing {
                claim,
                session: entry.session,
                page: entry.page,
            },
        );
        Some(Ok(claim))
    }

    /// Where a served page companion sits now, `None` once it is gone (upstream's `companionPagePlace`). A soft-closed
    /// page still serves, from the window whose undoable close holds it.
    pub(crate) fn companion_page_place(&self, serving: &CompanionPageServing) -> Option<RemotePagePlace> {
        self.served_companion_page(serving.session, serving.page)?;
        Some(RemotePagePlace {
            window: self.library().window_holding_session(serving.session)?,
            session: serving.session,
            pane: None,
        })
    }

    /// Ends every attachment of page `page`, which left its slot here (upstream's `endCompanionPageServing`): its
    /// unclaimed tokens, its claims not adopted yet and its channels.
    pub(crate) fn end_companion_page_serving(&mut self, page: Uuid) {
        let companions = &mut self.remote.page_serve.companions;
        companions.tokens.retain(|_, token| token.page != page);
        companions.claims.retain(|_, serving| serving.page != page);
        let ended: Vec<Uuid> = companions
            .streams
            .iter()
            .filter(|(_, stream)| stream.page() == page)
            .map(|(claim, _)| *claim)
            .collect();
        for claim in ended {
            if let Some(stream) = companions.streams.remove(&claim) {
                stream.shutdown();
            }
        }
    }

    /// Tells the viewer showing `parent`'s pages to show its new page companion `companion` (this build's
    /// `companion.page`): on a headless origin nothing shows the page here, so without it the page would wait unseen
    /// until a viewer attached the group again. A viewer showing the pages that does not list the kind is told nothing,
    /// and any other viewer attaches it with `live attach`.
    pub(crate) fn hand_companion_page_to_viewer(&mut self, parent: Uuid, companion: Uuid) {
        let body = Body::CompanionPage(PresentationCompanion {
            session: uuid_string(companion),
        });
        let holder = self.remote.hub.surface_holder(Surface::Pages, parent);
        if !holder.is_some_and(|holder| self.remote.hub.send_to_owner(body, holder.generation())) {
            tracing::info!(%parent, %companion, "no viewer takes the page companion; it waits for an attach");
        }
    }

    /// The page companion `session` showing page `page`, wherever an open window holds it, its undoable close included.
    pub(super) fn served_companion_page(&self, session: Uuid, page: Uuid) -> Option<&HtmlOverlay> {
        let row = self.library().held_session(session)?;
        if row.content() != SessionContent::Page {
            return None;
        }
        row.overlay.page().filter(|overlay| overlay.id == page)
    }

    /// How many page companion channels are adopted now.
    #[must_use]
    pub fn companion_page_streams(&self) -> usize {
        self.remote.page_serve.companions.streams.len()
    }

    /// Whether a page companion token is still waiting for its claim.
    #[must_use]
    pub fn companion_page_token_pending(&self, token: &str) -> bool {
        self.remote.page_serve.companions.tokens.contains_key(token)
    }
}
