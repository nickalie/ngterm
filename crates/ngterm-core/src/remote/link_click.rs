//! Paths clicked in a pane attached from another machine, opened by that machine (upstream's #923 and #999:
//! `RemoteLinkRefusal.swift`, `AppStore+LinkClickRequest.swift`, `AppStore+ForwardedClick.swift`,
//! `ControlServer+RemoteLinkClick.swift` and `ControlServer+ForwardedClick.swift`).
//!
//! **Viewer**: the link policy turns a bare, relative or `file://` path clicked in a remote pane into
//! [`Route::ForwardRemote`]. While this machine presents the session, the origin agreed [`LINK_CLICK_KIND`], nothing
//! here would hide the page it opens and the clicked pane has an origin twin, the path goes to the origin as typed in a
//! `link.click` frame with the origin's pane identity ([`Core::forward_remote_link_click`]); this machine never reads
//! or reveals it. A scratch running on its row's server or origin (#999) is named by that host's own scratch identity
//! on both sides, and the host resolves its click with the scratch's directory. A loopback web link clicked in a
//! program on the other host opens through a forward instead ([`super::link_forward`]). Any other outcome, and the
//! origin's `link.refused` answer, shows a short self-hiding HUD worded here from the refusal's reason and the
//! session's host, or plays the alert sound when a HUD, a cover, a zoomed terminal or this machine's own hidden page is
//! in the way.
//!
//! **Origin**: a `link.click` from the session's presenter ([`super::hub::PresentationHub::receive`]) is resolved with
//! that pane's directory as a click in that pane here would be, on the main thread as the control path reads a page it
//! hands over, and only a page route opens, handed to the presenter or not at all
//! ([`crate::commands::overlay_page`]'s forwarded open). It reveals nothing and opens no browser here. Every click it
//! cannot open answers the presenter with one `link.refused`. A forwarded page replaces a clicked page the presenter
//! hides, once every other check passed ([`super::page::open_remote_page`]).

use std::path::Path;

use uuid::Uuid;

use super::frames::{Body, PresentationLinkClick, PresentationLinkRefusal, PresentationMode};
use super::hub::{LEAD_REPORT_KIND, LINK_CLICK_KIND, PAGE_TEXT_KIND};
use super::peer::{self, RemotePeer};
use super::snapshot_offer::SnapshotCandidate;
use crate::Core;
use crate::html::HtmlSource;
use crate::html::text_page::{self, TextLog};
use crate::hud::HudSpec;
use crate::link_policy::{self, ClickOrigin, Route};
use crate::model::StatusPane;
use crate::pane_env::uuid_string;
use crate::persist::settings::LinkOpenMode;

/// A path clicked in a pane attached from another machine (upstream's `RemoteLinkClick`). `pane` is this machine's
/// identity of the clicked pane, not the origin's. `owner` is the clicked terminal when the click may run an `open`
/// rule here (a plain click on a detected link), whose context the rule runs with ([`super::opener_clicks`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteLinkClick {
    pub raw: String,
    pub session: Uuid,
    pub pane: Option<Uuid>,
    pub mode: LinkOpenMode,
    pub owner: Option<crate::keymap::SurfaceOwner>,
}

/// Why a path clicked in a pane attached from another machine was not opened (upstream's `RemoteLinkRefusal`). It
/// travels by its raw value, and the presenting machine builds the text itself, so no wording from the other machine
/// reaches the screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteLinkRefusal {
    RevealIntent,
    NotPresenter,
    OriginTooOld,
    PaneNotAttached,
    /// A HUD, a zoomed terminal or a cover on this machine would hide the page.
    Hidden,
    NotFound,
    /// The file exists on the other machine but is not a kind a page can show.
    NotAPage,
    /// The other machine could not open the page, for a busy slot or a pane led from there.
    NotOpened,
    /// The port forward that a loopback link clicked here needs to its host did not come up. Never sent.
    ForwardFailed,
    /// The file an `open` rule was offered could not be copied here. Never sent.
    SnapshotFailed,
}

impl RemoteLinkRefusal {
    pub const ALL: [Self; 10] = [
        Self::RevealIntent,
        Self::NotPresenter,
        Self::OriginTooOld,
        Self::PaneNotAttached,
        Self::Hidden,
        Self::NotFound,
        Self::NotAPage,
        Self::NotOpened,
        Self::ForwardFailed,
        Self::SnapshotFailed,
    ];

    /// The wire value.
    #[must_use]
    pub fn raw(self) -> &'static str {
        match self {
            Self::RevealIntent => "revealIntent",
            Self::NotPresenter => "notPresenter",
            Self::OriginTooOld => "originTooOld",
            Self::PaneNotAttached => "paneNotAttached",
            Self::Hidden => "hidden",
            Self::NotFound => "notFound",
            Self::NotAPage => "notAPage",
            Self::NotOpened => "notOpened",
            Self::ForwardFailed => "forwardFailed",
            Self::SnapshotFailed => "snapshotFailed",
        }
    }

    #[must_use]
    pub fn from_raw(raw: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|reason| reason.raw() == raw)
    }

    /// The refusal's text for a session attached from `host` (upstream's `message(host:)`), whose app is `peer`.
    #[must_use]
    pub fn message(self, host: &str, peer: RemotePeer) -> String {
        match self {
            Self::RevealIntent => {
                format!("the file is on {host}; only a file on this computer can be revealed in Finder")
            }
            Self::NotPresenter => {
                format!("another computer presents this session, so {host} cannot show the file here")
            }
            Self::OriginTooOld => peer::too_old(peer, host, "to open clicked files"),
            Self::PaneNotAttached => format!("this pane is not attached to {host}"),
            Self::Hidden => format!("the page from {host} would be hidden here"),
            Self::NotFound => format!("no such file on {host}"),
            Self::NotAPage => format!("{host} cannot show this file as a page"),
            Self::NotOpened => format!("{host} could not open the file here"),
            Self::ForwardFailed => format!("the port forward to {host} failed"),
            Self::SnapshotFailed => format!("the file from {host} could not be copied here"),
        }
    }
}

/// Whether `path` names something on disk.
fn exists(path: &str) -> bool {
    Path::new(path).try_exists().is_ok_and(|found| found)
}

impl Core {
    // MARK: - viewer

    /// Sends a path clicked in an attached pane to its origin, or reports why it cannot go (upstream's
    /// `LinkOpener.carryOut` `.forwardRemote` arm with `forwardRemoteLinkClick`): `reveal` (the reveal chord) is
    /// refused, as the file is on the other machine.
    pub fn forward_remote_link_click(&mut self, click: &RemoteLinkClick, reveal: bool) {
        let sent = if reveal {
            Err(RemoteLinkRefusal::RevealIntent)
        } else {
            self.send_remote_link_click(click)
        };
        if let Err(reason) = sent {
            self.refuse_remote_link_click(click.session, reason);
        }
    }

    /// A click an `open` rule may take is booked and goes even where a page would be hidden, asking for the snapshot
    /// alone, since a rule shows nothing over the session ([`super::opener_clicks`]).
    fn send_remote_link_click(&mut self, click: &RemoteLinkClick) -> Result<(), RemoteLinkRefusal> {
        let supported = self.origin_link_speaks(click.session, LINK_CLICK_KIND);
        let hidden = self.remote_link_page_hidden(click.session);
        let takes_leads = self.origin_link_speaks(click.session, LEAD_REPORT_KIND);
        let snapshots = self.may_book_opener_click(click);
        let mut frame = self.link_click_request(click, supported, hidden && !snapshots, takes_leads)?;
        if let Some((booked, openers)) = self.book_opener_click(click) {
            frame.click = Some(booked);
            frame.openers = Some(openers);
            frame.snapshot_only = hidden.then_some(true);
        } else if hidden {
            return Err(RemoteLinkRefusal::Hidden);
        }
        self.answer_origin(click.session, Body::LinkClick(frame));
        Ok(())
    }

    /// The frame that forwards `click` to its session's origin, or why it cannot go (upstream's `linkClickRequest`):
    /// this machine must present the session or, with an origin that takes lead reports (`origin_takes_leads`), lead
    /// the clicked pane; the origin must speak `link.click`, nothing here may hide the page it opens, and the clicked
    /// pane must have an origin twin.
    pub(crate) fn link_click_request(
        &self,
        click: &RemoteLinkClick,
        origin_supports_click: bool,
        hidden: bool,
        origin_takes_leads: bool,
    ) -> Result<PresentationLinkClick, RemoteLinkRefusal> {
        let row = self
            .library()
            .store_for_session(click.session)
            .and_then(|store| store.session(click.session));
        // this machine leads the origin's scratch under its own key, not the origin's identity the click carries
        let lead_pane = match row {
            Some(row) if click.pane.is_some() && click.pane == row.origin_scratch() => row.origin_scratch_client,
            _ => click.pane,
        };
        let leads = origin_takes_leads
            && lead_pane.is_some_and(|pane| self.live.leads.role(pane) == Some(crate::live::lead::LeadRole::Leader));
        let presentation = row
            .and_then(crate::model::Session::remote_presentation)
            .filter(|presentation| presentation.mode == PresentationMode::Presenter || leads)
            .ok_or(RemoteLinkRefusal::NotPresenter)?;
        if !origin_supports_click {
            return Err(RemoteLinkRefusal::OriginTooOld);
        }
        if hidden {
            return Err(RemoteLinkRefusal::Hidden);
        }
        // a scratch running on the server or the origin is named by that host's own identity on both sides
        let host_scratch = row.and_then(crate::model::Session::host_scratch_identity);
        let pane = click
            .pane
            .and_then(|local| {
                (Some(local) == host_scratch)
                    .then_some(local)
                    .or_else(|| presentation.binding.remote_pane(local))
            })
            .ok_or(RemoteLinkRefusal::PaneNotAttached)?;
        Ok(PresentationLinkClick::new(click.raw.clone(), pane, click.mode))
    }

    /// Reports a click that was not carried out with a panel that hides itself, as a failed attach does, or with the
    /// alert sound when that panel would replace another HUD or not be seen (upstream's `refuseRemoteLinkClick`).
    pub(crate) fn refuse_remote_link_click(&mut self, session: Uuid, reason: RemoteLinkRefusal) {
        self.refuse_remote_link_naming(session, reason, None);
    }

    /// As [`Self::refuse_remote_link_click`], the panel's text followed by `address` when it is given.
    pub(crate) fn refuse_remote_link_naming(
        &mut self,
        session: Uuid,
        reason: RemoteLinkRefusal,
        address: Option<&str>,
    ) {
        if reason != RemoteLinkRefusal::Hidden
            && !self.remote_link_page_hidden(session)
            && self.open_link_refusal_hud(session, reason, address)
        {
            return;
        }
        self.play_status_sound("default".to_owned());
    }

    fn open_link_refusal_hud(&mut self, session: Uuid, reason: RemoteLinkRefusal, address: Option<&str>) -> bool {
        let Some(host) = self
            .library()
            .store_for_session(session)
            .and_then(|store| store.session(session))
            .and_then(|found| found.remote_host().map(str::to_owned))
        else {
            return false;
        };
        let peer = self.remote_row_peer(session, &host);
        let spec = HudSpec {
            hide_after: Some(super::attach::ERROR_SECONDS),
            ..HudSpec::new(match address {
                Some(address) => format!("{}: {address}", reason.message(&host, peer)),
                None => reason.message(&host, peer),
            })
        };
        let placement = crate::commands::hud::Placement::default();
        if crate::commands::hud::open(self, Some(&uuid_string(session)), None, spec, &placement).is_err() {
            return false;
        }
        let generation = self
            .library()
            .store_for_session(session)
            .and_then(|store| store.session(session))
            .map(|found| found.overlay.generation);
        if let Some(generation) = generation {
            self.remote.viewer.link_refusal_huds.insert(session, generation);
        }
        true
    }

    /// Whether `session`'s live HUD is still the refusal panel a forwarded click opened, which a mirrored HUD replaces
    /// rather than waiting behind (upstream's `showsRemoteLinkRefusal`).
    pub(crate) fn shows_remote_link_refusal(&self, session: Uuid) -> bool {
        let Some(generation) = self.remote.viewer.link_refusal_huds.get(&session) else {
            return false;
        };
        self.library()
            .store_for_session(session)
            .and_then(|store| store.session(session))
            .is_some_and(|found| found.overlay.hud_active() && found.overlay.generation == *generation)
    }

    /// Whether this machine would hide a page or panel over `session` (upstream's `remoteLinkPageHidden`): a HUD
    /// already up other than a refusal panel, a shown cover, a hidden one of this machine's own (a hidden replica page
    /// the origin replaces does not count), or a zoomed terminal in its window.
    fn remote_link_page_hidden(&self, session: Uuid) -> bool {
        let Some(found) = self
            .library()
            .store_for_session(session)
            .and_then(|store| store.session(session))
        else {
            return true;
        };
        if found.overlay.hud_active() && !self.shows_remote_link_refusal(session) {
            return true;
        }
        if found.cover_overlay_visible() {
            return true;
        }
        let replica = found.overlay.page().is_some_and(|page| page.replica_of.is_some());
        if found.cover_overlay_active() && !replica {
            return true;
        }
        self.library()
            .window_id_for_session(session)
            .is_some_and(|window| self.zoom_target(window).is_some())
    }

    // MARK: - origin

    /// Opens the page a path clicked on viewer `from` names, on that viewer, the way a click in that pane here would,
    /// and never on this machine (upstream's `receiveForwardedClick`); a click it cannot open is answered with one
    /// refusal to that viewer.
    pub(super) fn receive_forwarded_click(&mut self, session: Uuid, from: i64, click: &PresentationLinkClick) {
        if let Err(reason) = self.open_forwarded_click(session, from, click) {
            let refusal = Body::LinkRefused(PresentationLinkRefusal {
                reason,
                click: click.click,
            });
            self.remote.hub.send_to_owner(refusal, from);
        }
    }

    fn open_forwarded_click(
        &mut self,
        session: Uuid,
        from: i64,
        click: &PresentationLinkClick,
    ) -> Result<(), RemoteLinkRefusal> {
        let cwd = self
            .forwarded_click_cwd(session, click.pane)
            .ok_or(RemoteLinkRefusal::PaneNotAttached)?;
        if link_policy::names_foreign_absolute_path(&click.raw) {
            return Err(RemoteLinkRefusal::NotFound);
        }
        let origin = ClickOrigin::Pane(session);
        let candidates = link_policy::locations(&click.raw, origin, Some(&cwd));
        let route = link_policy::resolved_route(&click.raw, &candidates, click.mode, origin, exists);
        // a location nobody found routes as typed, and a relative one then has nothing to open
        if route == Route::Ignore && !candidates.is_empty() {
            return Err(RemoteLinkRefusal::NotFound);
        }
        if route
            .local_file()
            .is_some_and(|file| !file.try_exists().is_ok_and(|found| found))
        {
            return Err(RemoteLinkRefusal::NotFound);
        }
        let selectors = self.snapshot_selectors(click, from);
        if let Some(id) = click.click
            && let Some(candidate) = SnapshotCandidate::find(&route, &selectors)
        {
            self.offer_snapshot(candidate, id, from);
            return Ok(());
        }
        if click.snapshot_only == Some(true) {
            return Err(RemoteLinkRefusal::Hidden);
        }
        let path = |path: std::path::PathBuf| path.to_string_lossy().into_owned();
        // a viewer without live text pages is handed the plain page it can show
        let log = (route.opens_as_log() && self.remote.hub.supports(PAGE_TEXT_KIND, from)).then_some(TextLog {
            tail: text_page::DEFAULT_TAIL,
            follow: true,
        });
        let (source, size_percent) = match route {
            Route::Image { path: file, .. } => (HtmlSource::Image { path: path(file) }, None),
            Route::Markdown {
                path: file,
                size_percent,
                ..
            } => (HtmlSource::Markdown { path: path(file) }, size_percent),
            Route::Document {
                path: file,
                size_percent,
                ..
            } => (HtmlSource::Document { path: path(file) }, size_percent),
            Route::Pdf {
                path: file,
                size_percent,
                ..
            } => (HtmlSource::Pdf { path: path(file) }, size_percent),
            Route::Text {
                path: file,
                line,
                size_percent,
                ..
            } => (HtmlSource::Text { path: path(file), line }, size_percent),
            _ => return Err(RemoteLinkRefusal::NotAPage),
        };
        if self.open_forwarded_link(source, session, from, size_percent, log) {
            Ok(())
        } else {
            Err(RemoteLinkRefusal::NotOpened)
        }
    }

    /// The directory of the pane or scratch a forwarded click names, by its identity (upstream's
    /// `forwardedClickPane`); `None` for one that is neither the session's primary, its split nor the scratch its
    /// layout names.
    fn forwarded_click_cwd(&self, session: Uuid, pane: Uuid) -> Option<String> {
        let found = self.presented_session(session)?;
        let scratch = super::presentation_layout(found, None).and_then(|layout| layout.scratch);
        let role = if pane == found.pane_identity {
            StatusPane::Left
        } else if Some(pane) == found.split_pane_identity {
            StatusPane::Right
        } else if Some(pane) == scratch {
            StatusPane::Scratch
        } else {
            return None;
        };
        Some(found.cwd_for(role).to_owned())
    }
}

#[cfg(test)]
#[path = "link_click_tests.rs"]
mod tests;
