//! What a page's web view reports, settled into the page the model reads (upstream's `HtmlOverlayPage` and
//! `HtmlOverlayView.strip`): how a load ends (`loadPending`, `committed`), what the page reports as shown (`pageURL`,
//! `browserURL`, `urlChanged`), the strip's buttons, and how a page follows a changed theme (`applyTheme`). Shared by
//! the desktop's web engines and the mobile apps' web views.

use url::Url;

use super::navigation::file_path;
use super::{
    HtmlOverlay, HtmlOverlayTheme, HtmlPageInfo, HtmlPageKind, HtmlSource, markdown_link_path, replica_path,
    replica_url_of,
};

/// Why the replica scheme's handler refuses a read: it names another page, or the page is no replica.
pub const NOT_THIS_PAGE: &str = "not a file of this page";
/// Why a page failed whose web process ended.
pub const PROCESS_ENDED: &str = "web content process terminated";

/// The file on the machine that opened page `page`, spelled as that machine spells `origin` (the page's file, or a
/// link page's grant root), that a replica-scheme read of `uri` asks for; `None` for an address that names another page (upstream's
/// `HtmlPageSchemeHandler` host check).
#[must_use]
pub fn replica_read(uri: &str, page: uuid::Uuid, origin: &str) -> Option<String> {
    let url = Url::parse(uri).ok()?;
    replica_url_of(&url, page)
        .then(|| super::replica_file_path(&url, origin))
        .flatten()
}

/// One thing a page's main-frame load reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadEvent {
    Started,
    Committed,
    Finished,
    /// A load superseded by the next one; that one has its own outcome.
    Cancelled,
    Terminated,
    /// `WebKit`'s policy-change interruption: a policy cancel, a redirect handed off, a response it cannot show.
    Interrupted(String),
    Failed(String),
}

/// What the model is told after an event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadOutcome {
    None,
    Loading,
    Loaded,
    Failed(String),
}

/// Keeps a page's main-frame load ending loaded or failed (upstream's `loadPending` and `committed`): `pending` is a
/// load in flight, explicit or started by the page, `committed` a document the web process still shows, which an
/// interrupted load leaves in place, `explicit` that the app started the pending load, and `provisional` where the
/// pending load stands before it commits.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LoadTracker {
    pending: bool,
    committed: bool,
    explicit: bool,
    provisional: Provisional,
}

/// A pending load before its main response, and the frame navigation the policy refused meanwhile, read as the load's
/// own (upstream's refused main-frame navigation while `loadPending`): a redirect a chromeless page keeps off its
/// origin, which `WebKitGTK` names no frame for. With nothing shown yet that is the only frame that can ask; over a
/// shown document the old document's frames can ask too, which `WebKitGTK` does not tell apart, so a clicked
/// navigation is never recorded (upstream never names a user's navigation blocked) and the load's own main response
/// ends the window, its navigation steps being behind it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
enum Provisional {
    /// No load is in flight, or its main response arrived or it committed.
    #[default]
    None,
    Open,
    Refused(String),
}

impl LoadTracker {
    /// The app starts a load.
    pub fn begin(&mut self) {
        self.pending = true;
        self.explicit = true;
        self.provisional = Provisional::Open;
    }

    /// Whether the web process still shows a document (upstream's `committed`).
    #[must_use]
    pub fn committed(&self) -> bool {
        self.committed
    }

    /// The policy refused a frame navigation to `url` the user did not click (one `WebKitGTK` names no frame for):
    /// kept while the pending load waits for its main response, and read as that load's own (see [`Provisional`]).
    pub fn refused(&mut self, url: &str) {
        if self.pending && self.provisional != Provisional::None {
            self.provisional = Provisional::Refused(url.to_owned());
        }
    }

    /// The main frame's response arrived: the pending load's navigation steps are behind it, so a refusal recorded
    /// before was not its own and a later one is not either.
    pub fn responded(&mut self) {
        self.provisional = Provisional::None;
    }

    /// Settles `event`.
    pub fn handle(&mut self, event: &LoadEvent) -> LoadOutcome {
        match event {
            LoadEvent::Started => {
                self.pending = true;
                self.provisional = Provisional::Open;
                LoadOutcome::Loading
            }
            LoadEvent::Committed => {
                self.committed = true;
                self.provisional = Provisional::None;
                LoadOutcome::None
            }
            // `WebKitGTK` also finishes a load it reported failed: the failure stands
            LoadEvent::Finished if self.pending => self.settle(),
            LoadEvent::Finished | LoadEvent::Cancelled => LoadOutcome::None,
            LoadEvent::Interrupted(_) if !self.pending => LoadOutcome::None,
            // a refusal of the load's own navigation fails it, as upstream does whoever started the load and whatever
            // is shown; any other interruption fails only a load with nothing shown, the shown document staying
            LoadEvent::Interrupted(message) => match std::mem::take(&mut self.provisional) {
                Provisional::Refused(url) => self.fail(format!("navigation blocked: {url}")),
                _ if !self.committed => self.fail(message.clone()),
                _ => self.settle(),
            },
            LoadEvent::Failed(message) => self.fail(message.clone()),
            LoadEvent::Terminated => {
                self.committed = false;
                self.fail(PROCESS_ENDED.to_owned())
            }
        }
    }

    /// The policy refused the main frame's response for `url`. `WebKitGTK` asks once the load started, where `WebKit` on
    /// macOS refuses a page's own direct navigation before it starts and the shown document stays, so a load the app
    /// started, or one with nothing shown, fails here; a page's own load over a shown document settles. A refused
    /// navigation step (a redirect) fails through [`Self::refused`] instead.
    pub fn blocked(&mut self, url: &str) -> LoadOutcome {
        if !self.pending {
            return LoadOutcome::None;
        }
        if !self.explicit && self.committed {
            return self.settle();
        }
        self.fail(format!("navigation blocked: {url}"))
    }

    /// A link page's load failed (upstream's `reportFailure` for a page with a link grant): a followed link that cannot
    /// be read leaves the shown document in place, while a first load with nothing shown fails.
    pub fn failed_over_shown(&mut self, message: String) -> LoadOutcome {
        if !self.pending {
            return LoadOutcome::None;
        }
        if self.committed {
            self.settle()
        } else {
            self.fail(message)
        }
    }

    /// A failure outside `WebKit`'s events (a store or a file that cannot be read).
    pub fn fail(&mut self, message: String) -> LoadOutcome {
        self.end();
        LoadOutcome::Failed(message)
    }

    fn settle(&mut self) -> LoadOutcome {
        self.end();
        LoadOutcome::Loaded
    }

    fn end(&mut self) {
        self.pending = false;
        self.explicit = false;
        self.provisional = Provisional::None;
    }
}

/// A file path's URL; `None` for a path that is not absolute. A `/` path names a file on another machine where this
/// one spells paths otherwise (a replica's, from a Mac or Linux, on Windows): its URL is built from the path as is.
fn file_url(path: &str) -> Option<Url> {
    Url::from_file_path(path).ok().or_else(|| {
        let mut url = Url::parse("file:///").ok()?;
        path.starts_with('/').then(|| url.set_path(&path.replace('%', "%25")))?;
        Some(url)
    })
}

/// The source's own address: a file page's file (a replica's on the machine that opened it), a URL page's URL.
fn source_url(source: &HtmlSource) -> Option<Url> {
    match source {
        HtmlSource::File { path, .. }
        | HtmlSource::Replica { path, .. }
        | HtmlSource::Image { path }
        | HtmlSource::Markdown { path }
        | HtmlSource::Text { path, .. }
        | HtmlSource::Document { path }
        | HtmlSource::Pdf { path } => file_url(path),
        HtmlSource::Url(url) => Some(url.clone()),
        HtmlSource::Unreadable { .. } => None,
    }
}

/// What the page shows (upstream's `pageURL`): a browsing page the address taken at commit (its source before one), a
/// text-loaded file page its file, a replica's scheme address the file it names on the machine that opened the page,
/// else the web view's address unless it is an `about:` one, else the source.
/// `web` is the web view's address as the app spells it.
#[must_use]
pub fn page_url(overlay: &HtmlOverlay, shown: Option<&Url>, web: Option<&Url>) -> Option<Url> {
    // its address names the staged bytes, never the file
    if overlay.source.kind() == HtmlPageKind::Pdf {
        return source_url(&overlay.source);
    }
    if overlay.flags.browse
        && let HtmlSource::Url(source) = &overlay.source
    {
        return Some(shown.unwrap_or(source).clone());
    }
    if overlay.text_loaded()
        && let HtmlSource::File { path, .. }
        | HtmlSource::Image { path }
        | HtmlSource::Markdown { path }
        | HtmlSource::Text { path, .. }
        | HtmlSource::Document { path } = &overlay.source
    {
        return file_url(path);
    }
    // a link page shows the file it last committed, its own before that
    if let Some(grant) = &overlay.markdown_links {
        match &overlay.source {
            HtmlSource::Markdown { path } => {
                return shown
                    .and_then(markdown_link_path)
                    .map_or_else(|| file_url(path), |shown| file_url(&shown));
            }
            HtmlSource::Replica { .. } => {
                let shown = shown.and_then(|shown| super::replica_file_path(shown, &grant.root));
                let path = shown.as_deref().unwrap_or(&grant.path);
                // a path no host URL spells (a Windows one here) is reported as its page address spells it
                return file_url(path).or_else(|| {
                    let address = super::replica_file_url(overlay.id, path)?;
                    file_url(&replica_path(&address)?)
                });
            }
            _ => {}
        }
    }
    // a replica's scheme address names this machine's page id; what it shows is that path on the other machine
    if let Some(path) = web.and_then(replica_path) {
        return file_url(&path);
    }
    if let Some(web) = web.filter(|web| web.scheme() != "about") {
        return Some(web.clone());
    }
    source_url(&overlay.source)
}

/// The page report (upstream's `reportPage`): a file address as its path, a title only when not empty.
#[must_use]
pub fn page_info(url: &Url, title: Option<&str>, can_go_back: bool, can_go_forward: bool) -> HtmlPageInfo {
    HtmlPageInfo {
        page: if url.scheme() == "file" {
            file_path(url)
        } else {
            url.as_str().to_owned()
        },
        title: title.filter(|title| !title.is_empty()).map(str::to_owned),
        can_go_back,
        can_go_forward,
    }
}

/// What a hand-off to the web browser opens (upstream's `browserURL`): a file page its own file, never one it navigated
/// to; a URL page what it shows (a browsing page the address taken at commit) while that is HTTP(S), else its source.
#[must_use]
pub fn browser_url(overlay: &HtmlOverlay, shown: Option<&Url>, web: Option<&Url>) -> Option<Url> {
    match &overlay.source {
        HtmlSource::File { path, .. } | HtmlSource::Image { path } => file_url(path),
        // a clicked HTML file would run its scripts in a browser
        HtmlSource::Replica { .. }
        | HtmlSource::Markdown { .. }
        | HtmlSource::Text { .. }
        | HtmlSource::Document { .. }
        | HtmlSource::Pdf { .. }
        | HtmlSource::Unreadable { .. } => None,
        HtmlSource::Url(original) => {
            let current = if overlay.flags.browse { shown } else { web };
            Some(
                current
                    .filter(|url| matches!(url.scheme(), "http" | "https"))
                    .unwrap_or(original)
                    .clone(),
            )
        }
    }
}

/// The address a browsing page shows after the web view's address became `web` (upstream's `urlChanged`): a pending
/// load names its address before its document replaces the shown one, so a change of origin waits for the commit,
/// while one on the shown origin (a fragment, `pushState`) is taken at once. Two addresses without a web origin
/// compare equal, as upstream's optional origins do.
#[must_use]
pub fn shown_after_change(shown: Option<&Url>, web: Option<&Url>) -> Option<Url> {
    match (shown, web) {
        (Some(shown), Some(web)) if HtmlSource::origin_of(web) == HtmlSource::origin_of(shown) => Some(web.clone()),
        (shown, _) => shown.cloned(),
    }
}

/// [`shown_after_change`] for a page of `overlay`'s: a link page's pending load names a file not read yet, which may
/// never load, so only a change within the shown file (a fragment) is taken before the commit (upstream's `urlChanged`).
#[must_use]
pub fn shown_after_page_change(overlay: &HtmlOverlay, shown: Option<&Url>, web: Option<&Url>) -> Option<Url> {
    if overlay.markdown_links.is_none() {
        return shown_after_change(shown, web);
    }
    match (shown, web) {
        (Some(shown), Some(web)) if shown.path() == web.path() => Some(web.clone()),
        (shown, _) => shown.cloned(),
    }
}

/// Whether a page report of `info` goes out: unless the model's value as last applied (`model`) and the page's last
/// post (`reported`) both hold it. The model alone lags: a report posted but not yet applied leaves it at the value
/// before, so a reload's title reported cleared and then back would read as unchanged and the title stay cleared.
#[must_use]
pub fn needs_report(model: Option<&HtmlPageInfo>, reported: Option<&HtmlPageInfo>, info: &HtmlPageInfo) -> bool {
    model != Some(info) || reported != Some(info)
}

/// One item of the identity strip, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StripItem {
    Back,
    Forward,
    Reload,
    /// The identity label and the page's title.
    Identity,
    Browser,
    /// Show in the file manager: a file page's.
    Files,
    /// Copy the address: a URL page's.
    CopyLink,
    /// Hide the page with its scope, its slot keeping it running (upstream's `hideHtmlOverlay`).
    Hide,
    Close,
}

/// The strip of `overlay` (upstream's `HtmlOverlayView.strip`): `None` for a chromeless page; navigation adds the
/// history and reload buttons before the identity and the hand-offs after it; the close button always ends it, after
/// the hide button while `hide_shown` (upstream's `hideShown`): Settings ▸ Interface ▸ Hide overlays puts the title
/// bar's overlays button on, without which nothing on screen would bring a hidden page back. A page companion's page
/// never offers Hide.
#[must_use]
pub fn strip_items(overlay: &HtmlOverlay, hide_shown: bool) -> Option<Vec<StripItem>> {
    if overlay.flags.chromeless {
        return None;
    }
    let mut items = Vec::new();
    if overlay.flags.navigation {
        items.extend([StripItem::Back, StripItem::Forward, StripItem::Reload]);
    }
    items.push(StripItem::Identity);
    // a replica's file is on another machine: no hand-off reaches it from here
    let sharing = match overlay.source {
        HtmlSource::File { .. } => Some(StripItem::Files),
        HtmlSource::Url(_) => Some(StripItem::CopyLink),
        HtmlSource::Replica { .. }
        | HtmlSource::Image { .. }
        | HtmlSource::Markdown { .. }
        | HtmlSource::Text { .. }
        | HtmlSource::Document { .. }
        | HtmlSource::Pdf { .. }
        | HtmlSource::Unreadable { .. } => None,
    };
    if overlay.flags.navigation
        && let Some(sharing) = sharing
    {
        items.extend([StripItem::Browser, sharing]);
    }
    // a page companion's page is its row, which never hides
    if hide_shown && !overlay.row {
        items.push(StripItem::Hide);
    }
    items.push(StripItem::Close);
    Some(items)
}

/// The strip's tooltip on the identity (upstream's `.help(overlay.current?.page ?? sourceText)`).
#[must_use]
pub fn identity_tooltip(overlay: &HtmlOverlay) -> String {
    overlay
        .current
        .as_ref()
        .map_or_else(|| overlay.source.text(), |current| current.page.clone())
}

/// What a page does when the terminal theme may have changed (upstream's `applyTheme`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemeChange {
    /// The theme is the one the page already has.
    Unchanged,
    /// The page's scripts are installed again with the new theme, which its next load wears: a URL page.
    Reinstall,
    /// The scripts are installed again and the page reloads what it shows to wear the theme now: a themed (file) page.
    ReinstallAndReload,
}

/// How a page showing `current` follows `next`; `themed` is a file page. Nothing is evaluated in the live document:
/// script the app runs there carries a user gesture the page's own code could borrow.
#[must_use]
pub fn theme_change(current: &HtmlOverlayTheme, next: &HtmlOverlayTheme, themed: bool) -> ThemeChange {
    if current == next {
        ThemeChange::Unchanged
    } else if themed {
        ThemeChange::ReinstallAndReload
    } else {
        ThemeChange::Reinstall
    }
}

#[cfg(test)]
mod tests;
