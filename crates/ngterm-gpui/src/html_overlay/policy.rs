//! The page's `WebKit` specifics as pure functions, carried over from the GTK build's `html_overlay/policy.rs` (WPE
//! `WebKit` asks the same questions as `WebKitGTK`): how a policy decision maps onto the shared navigation policy, how
//! a load's events settle into the state the model reads (upstream's `loadPending`/`committed` in `HtmlOverlayPage`),
//! what the page reports as shown (upstream's `pageURL`, `browserURL`, `urlChanged`), the grant's own URI scheme, the
//! strip's buttons (upstream's `HtmlOverlayView.strip`), and how a page follows a changed theme (upstream's
//! `applyTheme`).
//!
//! `WebKit`'s `GLib` ports differ from `WKWebView` in two ways that shape this: a navigation
//! action names no target frame, so the main frame's origin is checked again on its response, which does say whether
//! it is the main frame's; and they have no `loadFileURL(_:allowingReadAccessTo:)`, so a granted file page loads
//! through [`GRANT_SCHEME`], whose handler serves only files inside the grant.

use std::path::{Path, PathBuf};

use ngterm_core::html::navigation::file_path;
#[cfg(target_os = "linux")]
use ngterm_core::html::{HtmlNavigationAction, HtmlNavigationTarget, REPLICA_SCHEME};
use ngterm_core::html::{
    HtmlOverlay, HtmlOverlayTheme, HtmlPageInfo, HtmlPageKind, HtmlSource, markdown_link_path, replica_path,
    replica_url_of, strictly_inside, volume,
};
#[cfg(target_os = "linux")]
use ngterm_wpe_client::TEXT_SCHEME;
use url::Url;

/// The scheme a granted file page loads through: every read passes the handler, which answers only inside the grant,
/// while `file:` stays a local scheme `WebKit` refuses to a non-local origin.
pub const GRANT_SCHEME: &str = "ngterm-file";

#[cfg(target_os = "linux")]
/// What `WebKitGTK` tells about a decision: a frame navigation (no target frame named), a new window, or the response
/// of the main frame or a subframe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecisionTarget {
    Frame,
    NewWindow,
    MainResponse,
    SubframeResponse,
}

#[cfg(target_os = "linux")]
/// The shared policy's view of a `WebKitGTK` decision: a clicked link is judged as the main frame's, where a hand-off
/// belongs; any other navigation as a subframe's, which admits what an iframe may load, the main frame being pinned
/// when its response arrives. `about:blank` is the exception: the documents the app hands over as a string load there,
/// with no response to pin them on, and the policy admits it in any frame but a text page's subframes, which a text
/// page cannot have (its text is inert data), so it is judged as the main frame's. A page's own text address reads
/// as `about:blank` too ([`app_uri`]); its response is judged again. Only a navigation or a new window counts as
/// clicked.
#[must_use]
pub fn navigation_action(url: Url, target: DecisionTarget, link_clicked: bool) -> HtmlNavigationAction {
    let frame = match target {
        DecisionTarget::NewWindow => HtmlNavigationTarget::NewWindow,
        DecisionTarget::MainResponse => HtmlNavigationTarget::MainFrame,
        DecisionTarget::SubframeResponse => HtmlNavigationTarget::Subframe,
        DecisionTarget::Frame => {
            if link_clicked || url.as_str() == "about:blank" {
                HtmlNavigationTarget::MainFrame
            } else {
                HtmlNavigationTarget::Subframe
            }
        }
    };
    let user_activated = link_clicked && matches!(target, DecisionTarget::Frame | DecisionTarget::NewWindow);
    HtmlNavigationAction {
        url,
        target: frame,
        user_activated,
    }
}

#[cfg(target_os = "linux")]
/// [`navigation_action`] for a page of `overlay`'s: a Markdown page holds no frame (its document loads nothing but
/// `data:` pictures), so each of its frame navigations is its main frame's, a link page's loads and history steps
/// included. The one frame of a PDF page is `WebKit`'s viewer, which it asks nothing about.
#[must_use]
pub fn page_navigation_action(
    url: Url,
    target: DecisionTarget,
    link_clicked: bool,
    overlay: &HtmlOverlay,
) -> HtmlNavigationAction {
    let mut action = navigation_action(url, target, link_clicked);
    let kind = overlay.source.kind();
    if target == DecisionTarget::Frame && matches!(kind, HtmlPageKind::Markdown | HtmlPageKind::Pdf) {
        action.target = HtmlNavigationTarget::MainFrame;
    }
    action
}

/// Where the engine keeps the parts of its own PDF viewer, which a PDF page shows in a frame; `WKWebView` draws a PDF
/// file in no frame.
#[cfg(target_os = "linux")]
const PDF_VIEWER: &str = "webkit-pdfjs-viewer://pdfjs/";
#[cfg(windows)]
const PDF_VIEWER: &str = "chrome-extension://mhjfbmdgcfjbbpaeojofohoefgiehjai/";

/// Whether `url`, which a frame of `overlay`'s page loads, is the engine's own PDF viewer on a PDF page, and none of the
/// navigation policy's.
#[cfg(any(target_os = "linux", windows))]
#[must_use]
pub fn is_pdf_viewer_frame(url: &str, overlay: &HtmlOverlay) -> bool {
    if overlay.source.kind() != HtmlPageKind::Pdf {
        return false;
    }
    // Chromium's viewer loads the page's own address in a frame of its own
    let staged = || cfg!(windows) && Url::parse(url).is_ok_and(|url| replica_url_of(&url, overlay.id));
    url.starts_with(PDF_VIEWER) || staged()
}

#[cfg(target_os = "linux")]
/// Whether a navigation or new-window request goes ahead in the page's own view. A real `file:` address would bypass
/// the grant and is never asked about; any other request asks the policy (`allows`, which raises a hand-off prompt the
/// policy offers), a new window's too, since that prompt is all a new window can lead to: the window itself never
/// opens (upstream's `decidePolicyFor` with a nil target frame).
#[must_use]
pub fn navigation_proceeds(uri: &str, new_window: bool, allows: impl FnOnce() -> bool) -> bool {
    let allowed = !uri.starts_with("file:") && allows();
    allowed && !new_window
}

#[cfg(target_os = "linux")]
/// The address page `page` loads its HTML file's text from: one that the app answers, so that the page can load it again.
#[must_use]
pub fn text_uri(page: uuid::Uuid) -> String {
    format!("{TEXT_SCHEME}://{page}/")
}

#[cfg(target_os = "linux")]
/// `uri` when it names the document of page `page`'s text address, which a form to itself gives a query.
#[must_use]
pub fn text_document(uri: &str, page: uuid::Uuid) -> Option<Url> {
    let url = Url::parse(uri).ok()?;
    let own = url.host_str() == Some(page.to_string().as_str());
    (own && url.scheme() == TEXT_SCHEME && url.path() == "/").then_some(url)
}

#[cfg(target_os = "linux")]
/// An address in the web view of `overlay`'s page as the app spells it: a granted file as the `file:` URI it stands
/// for, the page's own text as `about:blank`, its query and its fragment kept. Any other text address stays as it is,
/// which the policy refuses.
#[must_use]
pub fn app_uri(uri: &str, overlay: &HtmlOverlay) -> String {
    let text = text_document(uri, overlay.id).filter(|_| super::documents::shows_html_text(&overlay.source));
    match text {
        Some(url) => format!("about:blank{}", &url[url::Position::AfterPath..]),
        None => granted_file_uri(uri).unwrap_or_else(|| uri.to_owned()),
    }
}

#[cfg(target_os = "linux")]
/// The `file:` URI that `uri`, an address of [`GRANT_SCHEME`], stands for.
fn granted_file_uri(uri: &str) -> Option<String> {
    let rest = uri.strip_prefix(GRANT_SCHEME)?.strip_prefix(':')?;
    Some(format!("file:{rest}"))
}

#[cfg(target_os = "linux")]
/// The address a granted file page loads `path` from; `None` for a path that is not absolute.
#[must_use]
pub fn granted_uri(path: &str) -> Option<String> {
    let file = Url::from_file_path(path).ok()?;
    let rest = file.as_str().strip_prefix("file:")?;
    Some(format!("{GRANT_SCHEME}:{rest}"))
}

/// Why the replica scheme's handler refuses a read: it names another page, or the page is no replica.
pub const NOT_THIS_PAGE: &str = "not a file of this page";

#[cfg(target_os = "linux")]
/// Whether `uri` reads the replica scheme, which a page shown for another machine loads from.
#[must_use]
pub fn is_replica_uri(uri: &str) -> bool {
    uri.strip_prefix(REPLICA_SCHEME)
        .is_some_and(|rest| rest.starts_with(':'))
}

/// The file on the machine that opened page `page`, spelled as that machine spells `origin` (the page's file, or a
/// link page's grant root), that a replica-scheme read of `uri` asks for; `None` for an address that names another page (upstream's
/// `HtmlPageSchemeHandler` host check).
#[must_use]
pub fn replica_read(uri: &str, page: uuid::Uuid, origin: &str) -> Option<String> {
    let url = Url::parse(uri).ok()?;
    replica_url_of(&url, page)
        .then(|| ngterm_core::html::replica_file_path(&url, origin))
        .flatten()
}

/// Whether a link page's navigation to `url` reaches a file its source reads (`documents::read_linked`), checked before
/// the navigation goes ahead on an engine that shows a custom protocol's failed read as a document (`WKWebView`,
/// `WebView2`); any other navigation, and another page's, passes. The source judges the file again when it reads it. A
/// page shown for another machine names that machine's files, which only that machine judges, so its links pass.
///
/// # Errors
/// The source's refusal of the read.
#[cfg(any(target_os = "macos", windows))]
pub fn link_readable(overlay: &HtmlOverlay, url: &Url) -> Result<(), String> {
    let Some(grant) = overlay.markdown_links.as_ref() else {
        return Ok(());
    };
    if !replica_url_of(url, overlay.id) || matches!(overlay.source, HtmlSource::Replica { .. }) {
        return Ok(());
    }
    let file = markdown_link_path(url)
        .and_then(|path| ngterm_core::html::markdown_page::linked_document(&path, grant))
        .ok_or_else(|| super::documents::NOT_A_LINKED_FILE.to_owned())?;
    ngterm_app::documents::check_markdown_text(Path::new(&file))
}

/// The file on this machine a link page's read of `uri` asks for; `None` for an address that names another page.
#[must_use]
pub fn markdown_link_read(uri: &str, page: uuid::Uuid) -> Option<String> {
    let url = Url::parse(uri).ok()?;
    replica_url_of(&url, page).then(|| markdown_link_path(&url)).flatten()
}

#[cfg(target_os = "linux")]
/// The address a replica page loads its file from (upstream's `HtmlPageSchemeHandler.url(pageID:path:)`).
#[must_use]
pub fn replica_uri(page: uuid::Uuid, path: &str) -> Option<String> {
    ngterm_core::html::replica_file_url(page, path).map(String::from)
}

/// Why the grant's handler refuses a read.
pub const OUTSIDE_GRANT: &str = "outside the page's granted directory";
pub const NOT_A_FILE: &str = "not a file";

/// A page's grant as its reads are checked: the directory as a real path, and the volume the page named it on. On
/// Windows the two can differ: a mapped network drive resolves to its share, a `subst` drive or a junction to the
/// volume behind it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrantRoot {
    real: PathBuf,
    named_volume: Option<String>,
}

impl GrantRoot {
    /// The grant of directory `root` as the page's source names it; `None` when it does not resolve.
    #[must_use]
    pub fn new(root: &Path) -> Option<Self> {
        Some(Self {
            real: std::fs::canonicalize(root).ok()?,
            named_volume: volume(root),
        })
    }

    /// Whether `requested` is on a volume the grant names, as its page gave it or as it resolves; only such a request
    /// may reach the file system ([`granted_file`]).
    fn names_volume_of(&self, requested: &Path) -> bool {
        let requested = volume(requested);
        requested == volume(&self.real) || requested == self.named_volume
    }
}

/// The file a grant's read of `requested` serves: its real path when that sits strictly inside the grant and is a
/// regular file.
///
/// A path on a volume the grant names neither as its page gave it nor as it resolves (on Windows: another drive, or
/// another server's or share's file) is refused before the file system is asked. Resolving such a path would make
/// Windows open it, and a page could spell any server in a root-relative `/UNC/<server>/...` address: an SMB
/// connection to it hands over the user's NTLM credentials. The grant's own two volumes are the user's choice, so a
/// request on either is resolved, and containment is checked on the real paths, their volumes in any spelling
/// ([`strictly_inside`]).
///
/// # Errors
///
/// The refusal's text: no grant, a path outside it, or not a regular file.
pub fn granted_file(root: Option<&GrantRoot>, requested: Option<&Path>) -> Result<PathBuf, &'static str> {
    let (Some(root), Some(requested)) = (root, requested) else {
        return Err(OUTSIDE_GRANT);
    };
    if !root.names_volume_of(requested) {
        return Err(OUTSIDE_GRANT);
    }
    let resolved = requested.canonicalize().map_err(|_| OUTSIDE_GRANT)?;
    if !strictly_inside(&resolved, &root.real) {
        return Err(OUTSIDE_GRANT);
    }
    if !resolved.is_file() {
        return Err(NOT_A_FILE);
    }
    Ok(resolved)
}

/// `uri` without its fragment, as a request names it.
#[cfg(not(target_os = "linux"))]
#[must_use]
pub fn without_fragment(uri: &str) -> &str {
    uri.split_once('#').map_or(uri, |(address, _)| address)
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
    #[cfg(target_os = "linux")]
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
                self.fail("web content process terminated".to_owned())
            }
        }
    }

    /// The policy refused the main frame's response for `url`. `WebKitGTK` asks once the load started, where `WebKit` on
    /// macOS refuses a page's own direct navigation before it starts and the shown document stays, so a load the app
    /// started, or one with nothing shown, fails here; a page's own load over a shown document settles. A refused
    /// navigation step (a redirect) fails through [`Self::refused`] instead.
    #[cfg(target_os = "linux")]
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
                let shown = shown.and_then(|shown| ngterm_core::html::replica_file_path(shown, &grant.root));
                let path = shown.as_deref().unwrap_or(&grant.path);
                // a path no host URL spells (a Windows one here) is reported as its page address spells it
                return file_url(path).or_else(|| {
                    let address = ngterm_core::html::replica_file_url(overlay.id, path)?;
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

#[cfg(target_os = "linux")]
/// A failed load as the tracker reads it (upstream's `reportFailure`, the GTK build's `failure_event`): a cancel
/// superseded by the next load, a policy interruption, or a failure.
#[must_use]
pub fn failure_event(error: &ngterm_wpe_client::LoadError) -> LoadEvent {
    match error.kind {
        ngterm_wpe_client::LoadErrorKind::Cancelled => LoadEvent::Cancelled,
        ngterm_wpe_client::LoadErrorKind::Interrupted => LoadEvent::Interrupted(error.message.clone()),
        ngterm_wpe_client::LoadErrorKind::Failed => LoadEvent::Failed(error.message.clone()),
    }
}

#[cfg(target_os = "linux")]
/// The answer to a read of `uri` through [`GRANT_SCHEME`] by a page whose grant is `root` (a real path): the file when
/// it sits inside the grant, else the refusal (the GTK build's scheme handler).
#[must_use]
pub fn serve_granted(root: Option<&GrantRoot>, uri: &str) -> ngterm_wpe_client::SchemeResponse {
    let requested = granted_file_uri(uri)
        .and_then(|file| Url::parse(&file).ok())
        .and_then(|url| url.to_file_path().ok());
    match granted_file(root, requested.as_deref()) {
        Ok(path) => ngterm_wpe_client::SchemeResponse::File(path),
        Err(message) => ngterm_wpe_client::SchemeResponse::Error {
            kind: if message == NOT_A_FILE {
                ngterm_wpe_client::SchemeError::IsDirectory
            } else {
                ngterm_wpe_client::SchemeError::PermissionDenied
            },
            message: message.to_owned(),
        },
    }
}

#[cfg(test)]
mod tests {
    use ngterm_core::html::HtmlPageFlags;
    #[cfg(target_os = "linux")]
    use ngterm_core::html::{HtmlNavigationDecision, decide};

    use super::*;

    #[test]
    #[cfg(target_os = "linux")]
    fn a_load_error_reads_as_the_trackers_event() {
        let error = |kind| ngterm_wpe_client::LoadError {
            kind,
            message: "why".to_owned(),
        };
        assert_eq!(
            failure_event(&error(ngterm_wpe_client::LoadErrorKind::Cancelled)),
            LoadEvent::Cancelled
        );
        assert_eq!(
            failure_event(&error(ngterm_wpe_client::LoadErrorKind::Interrupted)),
            LoadEvent::Interrupted("why".to_owned())
        );
        assert_eq!(
            failure_event(&error(ngterm_wpe_client::LoadErrorKind::Failed)),
            LoadEvent::Failed("why".to_owned())
        );
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn the_grant_scheme_serves_files_inside_the_grant_and_refuses_the_rest() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        std::fs::create_dir(root.join("sub")).unwrap();
        std::fs::write(root.join("sub/page.html"), "x").unwrap();
        let grant = GrantRoot::new(&root);
        let uri = |path: &Path| granted_uri(&path.to_string_lossy()).unwrap();
        assert_eq!(
            serve_granted(grant.as_ref(), &uri(&root.join("sub/page.html"))),
            ngterm_wpe_client::SchemeResponse::File(root.join("sub/page.html"))
        );
        assert_eq!(
            serve_granted(grant.as_ref(), &uri(&root.join("sub"))),
            ngterm_wpe_client::SchemeResponse::Error {
                kind: ngterm_wpe_client::SchemeError::IsDirectory,
                message: NOT_A_FILE.to_owned()
            }
        );
        let outside = serve_granted(
            GrantRoot::new(&root.join("sub")).as_ref(),
            &uri(&root.join("other.html")),
        );
        assert_eq!(
            outside,
            ngterm_wpe_client::SchemeResponse::Error {
                kind: ngterm_wpe_client::SchemeError::PermissionDenied,
                message: OUTSIDE_GRANT.to_owned()
            }
        );
        assert!(matches!(
            serve_granted(None, &uri(&root.join("sub/page.html"))),
            ngterm_wpe_client::SchemeResponse::Error { .. }
        ));
        assert!(matches!(
            serve_granted(grant.as_ref(), "not a uri"),
            ngterm_wpe_client::SchemeResponse::Error { .. }
        ));
    }

    fn url(text: &str) -> Url {
        Url::parse(text).unwrap()
    }

    fn file_page(grant: Option<&str>, flags: HtmlPageFlags) -> HtmlOverlay {
        HtmlOverlay::new(
            HtmlSource::File {
                path: "/site/index.html".to_owned(),
                grant_root: grant.map(str::to_owned),
            },
            flags,
        )
    }

    fn url_page(flags: HtmlPageFlags) -> HtmlOverlay {
        HtmlOverlay::new(HtmlSource::Url(url("https://example.com/start")), flags)
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn a_new_window_asks_the_policy_for_its_prompt_and_never_proceeds() {
        let count = std::cell::Cell::new(0);
        let asked = &count;
        let allows = |answer: bool| {
            move || {
                asked.set(asked.get() + 1);
                answer
            }
        };
        assert!(!navigation_proceeds("https://a.test/", true, allows(true)));
        assert!(!navigation_proceeds("https://a.test/", true, allows(false)));
        assert_eq!(
            asked.get(),
            2,
            "a new window's link is asked about, so its hand-off prompt shows"
        );
        assert!(navigation_proceeds("https://a.test/", false, allows(true)));
        assert!(!navigation_proceeds("https://a.test/", false, allows(false)));
        assert_eq!(asked.get(), 4);
        assert!(!navigation_proceeds("file:///etc/passwd", false, allows(true)));
        assert!(!navigation_proceeds("file:///etc/passwd", true, allows(true)));
        assert_eq!(asked.get(), 4, "a real file: address is never asked about");
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn a_clicked_navigation_is_the_main_frames_and_anything_else_a_subframes() {
        let clicked = navigation_action(url("https://a.test/"), DecisionTarget::Frame, true);
        assert_eq!(
            (clicked.target, clicked.user_activated),
            (HtmlNavigationTarget::MainFrame, true)
        );
        let scripted = navigation_action(url("https://a.test/"), DecisionTarget::Frame, false);
        assert_eq!(
            (scripted.target, scripted.user_activated),
            (HtmlNavigationTarget::Subframe, false)
        );
        let window = navigation_action(url("https://a.test/"), DecisionTarget::NewWindow, true);
        assert_eq!(
            (window.target, window.user_activated),
            (HtmlNavigationTarget::NewWindow, true)
        );
        let response = navigation_action(url("https://a.test/"), DecisionTarget::MainResponse, true);
        assert_eq!(
            (response.target, response.user_activated),
            (HtmlNavigationTarget::MainFrame, false)
        );
        let sub = navigation_action(url("https://a.test/"), DecisionTarget::SubframeResponse, false);
        assert_eq!(sub.target, HtmlNavigationTarget::Subframe);
    }

    /// The document the app builds for a text page loads at `about:blank`, which `WebKitGTK` asks about as a frame
    /// navigation with no response after it: the text page's policy, which admits only the main frame's
    /// `about:blank`, lets it load; another `about:` address stays refused.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_text_pages_own_document_loads_at_about_blank() {
        let text = HtmlOverlay::new(
            HtmlSource::Text {
                path: "/x/app.log".to_owned(),
                line: None,
            },
            ngterm_core::html::HtmlPageFlags::default(),
        );
        let decided =
            |uri: &str| ngterm_core::html::decide(&navigation_action(url(uri), DecisionTarget::Frame, false), &text);
        assert_eq!(decided("about:blank"), ngterm_core::html::HtmlNavigationDecision::Allow);
        assert_eq!(
            decided("about:srcdoc"),
            ngterm_core::html::HtmlNavigationDecision::Cancel
        );
        let blank = navigation_action(url("about:blank"), DecisionTarget::Frame, false);
        assert_eq!(
            (blank.target, blank.user_activated),
            (HtmlNavigationTarget::MainFrame, false)
        );
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn a_url_page_is_pinned_at_its_main_response_and_offers_clicked_links_away() {
        let page = url_page(HtmlPageFlags::default());
        let decide_at = |text: &str, target, clicked| decide(&navigation_action(url(text), target, clicked), &page);
        assert_eq!(
            decide_at("https://other.test/", DecisionTarget::Frame, false),
            HtmlNavigationDecision::Allow,
            "a redirect is judged at its response"
        );
        assert_eq!(
            decide_at("https://other.test/", DecisionTarget::MainResponse, false),
            HtmlNavigationDecision::Cancel
        );
        assert_eq!(
            decide_at("https://example.com/next", DecisionTarget::MainResponse, false),
            HtmlNavigationDecision::Allow
        );
        assert_eq!(
            decide_at("https://other.test/", DecisionTarget::Frame, true),
            HtmlNavigationDecision::OpenExternal
        );
        assert_eq!(
            decide_at("https://other.test/", DecisionTarget::SubframeResponse, false),
            HtmlNavigationDecision::Allow
        );
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn a_granted_file_reads_back_as_its_file_uri() {
        let granted = granted_uri("/site/a b.html").unwrap();
        assert_eq!(granted, "ngterm-file:///site/a%20b.html");
        let page = file_page(Some("/site"), HtmlPageFlags::default());
        assert_eq!(app_uri(&granted, &page), "file:///site/a%20b.html");
        for uri in ["https://example.com/", "ngterm-filex:///x"] {
            assert_eq!(app_uri(uri, &page), uri);
        }
        assert_eq!(granted_uri("relative.html"), None);
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn only_a_text_page_s_own_address_reads_as_a_blank_page() {
        let text = file_page(None, HtmlPageFlags::default());
        let own = text_uri(text.id);
        assert_eq!(app_uri(&own, &text), "about:blank");
        assert_eq!(app_uri(&format!("{own}?page=2#a"), &text), "about:blank?page=2#a");
        let markdown = HtmlSource::Markdown {
            path: "/site/README.md".to_owned(),
        };
        let others = [
            file_page(Some("/site"), HtmlPageFlags::default()),
            url_page(HtmlPageFlags::default()),
            HtmlOverlay::new(markdown, HtmlPageFlags::default()),
        ];
        let mut refused = vec![
            (&text, format!("{own}logo.png")),
            (&text, text_uri(uuid::Uuid::new_v4())),
            (&text, format!("{}?page=2", text_uri(uuid::Uuid::new_v4()))),
        ];
        refused.extend(others.iter().map(|page| (page, text_uri(page.id))));
        for (page, uri) in refused {
            assert_eq!(app_uri(&uri, page), uri, "{:?}", page.source);
            for (target, clicked) in [
                (DecisionTarget::Frame, false),
                (DecisionTarget::Frame, true),
                (DecisionTarget::NewWindow, true),
                (DecisionTarget::MainResponse, false),
                (DecisionTarget::SubframeResponse, false),
            ] {
                let action = page_navigation_action(url(&uri), target, clicked, page);
                assert_eq!(
                    decide(&action, page),
                    HtmlNavigationDecision::Cancel,
                    "{uri} {target:?}"
                );
            }
        }
    }

    #[test]
    fn the_grant_serves_only_regular_files_strictly_inside_it() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        std::fs::create_dir(root.join("sub")).unwrap();
        let page = root.join("sub").join("page.html");
        std::fs::write(&page, "x").unwrap();
        let grant = GrantRoot::new(&root);
        assert_eq!(granted_file(grant.as_ref(), Some(&page)), Ok(page.clone()));
        // a verbatim Windows path (what canonicalizing gives there) takes `..` as a name
        #[cfg(not(windows))]
        assert_eq!(
            granted_file(grant.as_ref(), Some(&root.join("sub/../sub/page.html"))),
            Ok(page.clone())
        );
        assert_eq!(granted_file(grant.as_ref(), Some(&root.join("sub"))), Err(NOT_A_FILE));
        assert_eq!(granted_file(grant.as_ref(), Some(&root)), Err(OUTSIDE_GRANT));
        assert_eq!(
            granted_file(grant.as_ref(), Some(&root.join("..").join("x.html"))),
            Err(OUTSIDE_GRANT)
        );
        assert_eq!(
            granted_file(grant.as_ref(), Some(&root.join("missing.html"))),
            Err(OUTSIDE_GRANT)
        );
        assert_eq!(granted_file(None, Some(&page)), Err(OUTSIDE_GRANT));
    }

    #[test]
    fn a_load_ends_loaded_or_failed() {
        let mut load = LoadTracker::default();
        load.begin();
        assert_eq!(load.handle(&LoadEvent::Started), LoadOutcome::Loading);
        assert_eq!(load.handle(&LoadEvent::Committed), LoadOutcome::None);
        assert_eq!(load.handle(&LoadEvent::Finished), LoadOutcome::Loaded);
        assert_eq!(load.handle(&LoadEvent::Finished), LoadOutcome::None, "nothing pending");

        let mut failed = LoadTracker::default();
        failed.begin();
        assert_eq!(
            failed.handle(&LoadEvent::Failed("no host".to_owned())),
            LoadOutcome::Failed("no host".to_owned())
        );
        assert_eq!(
            failed.handle(&LoadEvent::Finished),
            LoadOutcome::None,
            "the failure stands"
        );
        assert_eq!(failed.handle(&LoadEvent::Cancelled), LoadOutcome::None);
    }

    #[test]
    fn a_page_that_stops_its_load_ends_it_and_the_reload_that_waits_behind_it() {
        for reloads in [0, 1] {
            let mut load = LoadTracker::default();
            load.begin();
            load.handle(&LoadEvent::Started);
            load.handle(&LoadEvent::Committed);
            for _ in 0..reloads {
                load.begin();
            }
            assert_eq!(load.handle(&LoadEvent::Cancelled), LoadOutcome::None);
            assert_eq!(load.handle(&LoadEvent::Finished), LoadOutcome::Loaded, "{reloads}");
        }
    }

    /// `WebKitGTK` finishes the load that the page's own move replaces, so the move is no load of the app's.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_refused_move_of_a_page_that_still_loads_leaves_it_loaded() {
        let mut load = LoadTracker::default();
        load.begin();
        for event in [
            LoadEvent::Started,
            LoadEvent::Committed,
            LoadEvent::Cancelled,
            LoadEvent::Finished,
            LoadEvent::Started,
        ] {
            load.handle(&event);
        }
        load.responded();
        assert_eq!(load.blocked("https://other.test/"), LoadOutcome::Loaded);
        assert_eq!(
            load.handle(&LoadEvent::Interrupted("cancelled".to_owned())),
            LoadOutcome::None
        );
    }

    #[test]
    fn an_interruption_fails_only_a_load_with_nothing_shown() {
        let interrupted = LoadEvent::Interrupted("Frame load was interrupted".to_owned());
        let mut fresh = LoadTracker::default();
        fresh.begin();
        assert_eq!(
            fresh.handle(&interrupted),
            LoadOutcome::Failed("Frame load was interrupted".to_owned())
        );
        let mut shown = LoadTracker::default();
        shown.handle(&LoadEvent::Committed);
        shown.handle(&LoadEvent::Started);
        assert_eq!(
            shown.handle(&interrupted),
            LoadOutcome::Loaded,
            "the shown document stays"
        );
        assert_eq!(shown.handle(&interrupted), LoadOutcome::None, "nothing pending");
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn a_navigation_refused_before_the_load_commits_names_the_interruption() {
        let interrupted = LoadEvent::Interrupted("Frame load was interrupted".to_owned());
        let blocked = LoadOutcome::Failed("navigation blocked: http://127.0.0.1:2/".to_owned());
        // a chromeless page's first load redirected off its origin
        let mut first = LoadTracker::default();
        first.begin();
        first.handle(&LoadEvent::Started);
        first.refused("http://127.0.0.1:2/");
        assert_eq!(first.handle(&interrupted), blocked);
        // an app reload over a shown document fails the same way
        let mut reload = LoadTracker::default();
        reload.handle(&LoadEvent::Committed);
        reload.handle(&LoadEvent::Finished);
        reload.begin();
        reload.refused("http://127.0.0.1:2/");
        assert_eq!(reload.handle(&interrupted), blocked);
        // after the load commits a refusal is a subframe's: an interruption keeps its own name
        let mut framed = LoadTracker::default();
        framed.begin();
        framed.handle(&LoadEvent::Committed);
        framed.refused("http://127.0.0.1:2/frame.html");
        assert_eq!(framed.handle(&LoadEvent::Finished), LoadOutcome::Loaded);
        let mut later = LoadTracker::default();
        later.begin();
        later.handle(&LoadEvent::Committed);
        later.refused("http://127.0.0.1:2/frame.html");
        later.handle(&LoadEvent::Started);
        assert_eq!(
            later.handle(&interrupted),
            LoadOutcome::Loaded,
            "the shown document stays"
        );
        // a page's own load over a shown document (a script's same-origin navigation) redirected off its origin
        let mut own = LoadTracker::default();
        own.begin();
        own.handle(&LoadEvent::Started);
        own.handle(&LoadEvent::Committed);
        assert_eq!(own.handle(&LoadEvent::Finished), LoadOutcome::Loaded);
        own.handle(&LoadEvent::Started);
        own.refused("http://127.0.0.1:2/");
        assert_eq!(own.handle(&interrupted), blocked);
        // the load's main response ends the window: an earlier refusal was the old document's, a later one too
        for refused_first in [true, false] {
            let mut responded = LoadTracker::default();
            responded.handle(&LoadEvent::Committed);
            responded.begin();
            if refused_first {
                responded.refused("http://127.0.0.1:2/frame.html");
            }
            responded.responded();
            responded.refused("http://127.0.0.1:2/frame.html");
            assert_eq!(
                responded.handle(&interrupted),
                LoadOutcome::Loaded,
                "an unshowable response keeps the shown document"
            );
        }
        // nothing pending records nothing
        let mut idle = LoadTracker::default();
        idle.refused("http://127.0.0.1:2/");
        idle.handle(&LoadEvent::Started);
        assert_eq!(
            idle.handle(&interrupted),
            LoadOutcome::Failed("Frame load was interrupted".to_owned())
        );
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn a_blocked_response_fails_an_app_load_or_one_with_nothing_shown() {
        let mut explicit = LoadTracker::default();
        explicit.handle(&LoadEvent::Committed);
        explicit.begin();
        assert_eq!(
            explicit.blocked("https://other.test/"),
            LoadOutcome::Failed("navigation blocked: https://other.test/".to_owned())
        );
        let mut own = LoadTracker::default();
        own.handle(&LoadEvent::Committed);
        own.handle(&LoadEvent::Started);
        assert_eq!(own.blocked("https://other.test/"), LoadOutcome::Loaded);
        assert_eq!(LoadTracker::default().blocked("https://x.test/"), LoadOutcome::None);
        let mut gone = LoadTracker::default();
        gone.handle(&LoadEvent::Committed);
        assert_eq!(
            gone.handle(&LoadEvent::Terminated),
            LoadOutcome::Failed("web content process terminated".to_owned())
        );
        assert!(!gone.committed());
    }

    #[test]
    fn the_page_shown_follows_upstreams_page_url() {
        let browse = url_page(HtmlPageFlags {
            browse: true,
            ..HtmlPageFlags::default()
        });
        let shown = url("https://moved.test/x");
        assert_eq!(
            page_url(&browse, None, Some(&shown)),
            Some(url("https://example.com/start"))
        );
        assert_eq!(page_url(&browse, Some(&shown), None), Some(shown.clone()));
        let text = file_page(None, HtmlPageFlags::default());
        assert_eq!(
            page_url(&text, None, Some(&url("about:blank"))),
            Some(url("file:///site/index.html"))
        );
        let granted = file_page(Some("/site"), HtmlPageFlags::default());
        let other = url("file:///site/other.html");
        assert_eq!(page_url(&granted, None, Some(&other)), Some(other.clone()));
        assert_eq!(
            page_url(&granted, None, Some(&url("about:blank"))),
            Some(url("file:///site/index.html"))
        );
        let info = page_info(&url("file:///site/a%20b.html"), Some(""), true, false);
        assert_eq!(
            info,
            HtmlPageInfo {
                page: "/site/a b.html".to_owned(),
                title: None,
                can_go_back: true,
                can_go_forward: false,
            }
        );
        assert_eq!(
            page_info(&url("https://example.com/"), Some("Home"), false, false).title,
            Some("Home".to_owned())
        );
    }

    #[test]
    fn the_browser_gets_a_file_pages_own_file_and_a_url_pages_web_address() {
        let granted = file_page(Some("/site"), HtmlPageFlags::default());
        assert_eq!(
            browser_url(&granted, None, Some(&url("file:///site/other.html"))),
            Some(url("file:///site/index.html"))
        );
        let pinned = url_page(HtmlPageFlags::default());
        let next = url("https://example.com/next");
        assert_eq!(browser_url(&pinned, None, Some(&next)), Some(next.clone()));
        assert_eq!(
            browser_url(&pinned, None, Some(&url("about:blank"))),
            Some(url("https://example.com/start"))
        );
        let browse = url_page(HtmlPageFlags {
            browse: true,
            ..HtmlPageFlags::default()
        });
        assert_eq!(
            browser_url(&browse, None, Some(&next)),
            Some(url("https://example.com/start")),
            "a browsing page takes its address at commit"
        );
    }

    #[test]
    fn a_shown_address_moves_on_its_origin_only() {
        let shown = url("https://a.test/one");
        let same = url("https://a.test/one#two");
        assert_eq!(shown_after_change(Some(&shown), Some(&same)), Some(same.clone()));
        assert_eq!(
            shown_after_change(Some(&shown), Some(&url("https://b.test/"))),
            Some(shown.clone())
        );
        assert_eq!(shown_after_change(None, Some(&same)), None);
        let file = url("file:///a.html");
        assert_eq!(
            shown_after_change(Some(&file), Some(&url("file:///b.html"))),
            Some(url("file:///b.html")),
            "no web origin on either side compares equal"
        );
    }

    #[test]
    fn the_strip_follows_the_flags_and_the_source() {
        use StripItem::{Back, Browser, Close, CopyLink, Files, Forward, Hide, Identity, Reload};
        assert_eq!(
            strip_items(&file_page(None, HtmlPageFlags::default()), true),
            Some(vec![Identity, Hide, Close])
        );
        let navigation = HtmlPageFlags {
            navigation: true,
            ..HtmlPageFlags::default()
        };
        assert_eq!(
            strip_items(&file_page(None, navigation), true),
            Some(vec![Back, Forward, Reload, Identity, Browser, Files, Hide, Close])
        );
        assert_eq!(
            strip_items(&url_page(navigation), true),
            Some(vec![Back, Forward, Reload, Identity, Browser, CopyLink, Hide, Close])
        );
        let chromeless = HtmlPageFlags {
            chromeless: true,
            navigation: true,
            ..HtmlPageFlags::default()
        };
        assert_eq!(strip_items(&file_page(None, chromeless), true), None);
        // a chromeless loopback URL page (#750) has no strip either
        let loopback = HtmlOverlay::new(
            HtmlSource::Url(url("http://127.0.0.1:8792/")),
            HtmlPageFlags {
                chromeless: true,
                ..HtmlPageFlags::default()
            },
        );
        assert_eq!(strip_items(&loopback, true), None);
        // a page shown for another machine offers no hand-off of a file that is not here
        let mut replica = HtmlOverlay::new(
            HtmlSource::Replica {
                path: "/origin/docs/index.html".to_owned(),
                content: ngterm_core::html::ReplicaContent::Html,
            },
            navigation,
        );
        replica.replica_of = Some(uuid::Uuid::new_v4());
        assert_eq!(
            strip_items(&replica, true),
            Some(vec![Back, Forward, Reload, Identity, Hide, Close])
        );
        assert_eq!(browser_url(&replica, None, None), None);
        assert_eq!(identity_tooltip(&replica), "/origin/docs/index.html");
    }

    /// Upstream's c43bf01: the strip offers Hide only while the title bar's overlays button is on, for every kind of
    /// page; the close button ends it either way, and a chromeless page still has no strip.
    #[test]
    fn the_strip_offers_hide_only_while_the_overlays_button_is_on() {
        use StripItem::{Back, Browser, Close, CopyLink, Files, Forward, Hide, Identity, Reload};
        let navigation = HtmlPageFlags {
            navigation: true,
            ..HtmlPageFlags::default()
        };
        let mut replica = HtmlOverlay::new(
            HtmlSource::Replica {
                path: "/origin/docs/index.html".to_owned(),
                content: ngterm_core::html::ReplicaContent::Html,
            },
            navigation,
        );
        replica.replica_of = Some(uuid::Uuid::new_v4());
        let pages = [
            (file_page(None, HtmlPageFlags::default()), vec![Identity, Close]),
            (
                file_page(None, navigation),
                vec![Back, Forward, Reload, Identity, Browser, Files, Close],
            ),
            (
                url_page(navigation),
                vec![Back, Forward, Reload, Identity, Browser, CopyLink, Close],
            ),
            (replica, vec![Back, Forward, Reload, Identity, Close]),
        ];
        for (page, without) in pages {
            assert_eq!(strip_items(&page, false), Some(without.clone()), "{:?}", page.source);
            let mut with = without;
            with.insert(with.len() - 1, Hide);
            assert_eq!(strip_items(&page, true), Some(with), "{:?}", page.source);
        }
        let chromeless = HtmlPageFlags {
            chromeless: true,
            ..HtmlPageFlags::default()
        };
        assert_eq!(strip_items(&file_page(None, chromeless), false), None);
    }

    /// A page companion's page is its row: its strip never offers Hide (upstream's `hideShown` with `content == .terminal`).
    #[test]
    fn a_page_companions_strip_offers_no_hide() {
        use StripItem::{Close, Identity};
        let mut row = file_page(None, HtmlPageFlags::default());
        row.row = true;
        assert_eq!(strip_items(&row, true), Some(vec![Identity, Close]));
    }

    /// A replica loads from its page's own `ngterm-page` address, and reports the origin's path as what it shows, never
    /// that address (upstream's `pageURL` on a replica's scheme URL); a read naming another page's id is not its own.
    #[test]
    #[cfg(target_os = "linux")]
    fn a_replica_shows_the_origin_path_and_reads_only_its_own_addresses() {
        let page = uuid::Uuid::new_v4();
        let mut replica = HtmlOverlay::new(
            HtmlSource::Replica {
                path: "/origin/my docs/index.html".to_owned(),
                content: ngterm_core::html::ReplicaContent::Html,
            },
            HtmlPageFlags::default(),
        );
        replica.id = page;
        let address = replica_uri(page, "/origin/my docs/index.html").unwrap();
        assert!(is_replica_uri(&address) && !is_replica_uri("ngterm-pages://x/y") && !is_replica_uri(GRANT_SCHEME));
        let web = Url::parse(&address).unwrap();
        let shown = page_url(&replica, None, Some(&web)).unwrap();
        assert_eq!(
            page_info(&shown, Some("Docs"), false, false).page,
            "/origin/my docs/index.html"
        );
        assert_eq!(
            page_url(&replica, None, None).map(|url| file_path(&url)).as_deref(),
            Some("/origin/my docs/index.html"),
            "before its first load it shows its source"
        );
        let asset = web.join("img/a.png").unwrap();
        let origin = "/origin/my docs/index.html";
        assert_eq!(
            replica_read(asset.as_str(), page, origin).as_deref(),
            Some("/origin/my docs/img/a.png")
        );
        assert_eq!(replica_read(asset.as_str(), uuid::Uuid::new_v4(), origin), None);
        assert_eq!(
            replica_read("ngterm-file:///origin/my%20docs/a.png", page, origin),
            None
        );
    }

    /// A replica of a Windows machine's page reads that machine's files in its spelling, whatever OS shows it and
    /// even after the engine respelled the address's `\` as `/`, as `WebView2` does.
    #[test]
    fn a_replica_of_a_windows_page_reads_the_files_as_windows_spells_them() {
        let page = uuid::Uuid::new_v4();
        let origin = r"C:\Users\u\my docs\index.html";
        let address = ngterm_core::html::replica_file_url(page, origin).unwrap();
        assert!(!address.as_str().contains('\\'), "{address}");
        assert_eq!(replica_read(address.as_str(), page, origin).as_deref(), Some(origin));
        let respelled = format!("ngterm-page://{page}/C:/Users/u/my%20docs/index.html");
        assert_eq!(replica_read(&respelled, page, origin).as_deref(), Some(origin));
        let asset = address.join("img/a.png").unwrap();
        assert_eq!(
            replica_read(asset.as_str(), page, origin).as_deref(),
            Some(r"C:\Users\u\my docs\img\a.png")
        );
        let rooted = address.join("/site.css").unwrap();
        assert_eq!(
            replica_read(rooted.as_str(), page, origin).as_deref(),
            Some(r"C:\site.css")
        );
        assert_eq!(replica_read(asset.as_str(), uuid::Uuid::new_v4(), origin), None);
    }

    #[test]
    fn a_report_the_model_has_not_applied_yet_does_not_hide_the_next_one() {
        let info = |title: Option<&str>| HtmlPageInfo {
            page: "/tmp/page.html".to_owned(),
            title: title.map(str::to_owned),
            can_go_back: false,
            can_go_forward: false,
        };
        let titled = info(Some("Page"));
        let cleared = info(None);
        // settled: the model and the last post hold it
        assert!(!needs_report(Some(&titled), Some(&titled), &titled));
        // a reload cleared the title (posted, not applied yet), then the title came back
        assert!(needs_report(Some(&titled), Some(&cleared), &titled));
        // the model moved on its own (a reload's reset) while the last post still holds it
        assert!(needs_report(Some(&cleared), Some(&titled), &titled));
        // the first report
        assert!(needs_report(None, None, &titled));
    }

    /// A request whose server the URL parser would read as the grant's (percent-escaped, a compatibility form) names
    /// another host to Windows, and never reaches the file system; `localhost` and its address are one.
    #[test]
    #[cfg(windows)]
    fn only_a_request_on_a_volume_the_grant_names_reaches_the_file_system() {
        let grant = |named: &str, real: &str| GrantRoot {
            real: PathBuf::from(real),
            named_volume: volume(Path::new(named)),
        };
        let on_nas = grant(r"\\NAS\share\site", r"\\?\UNC\NAS\share\site");
        assert!(on_nas.names_volume_of(Path::new(r"\\nas\Share\site\index.html")));
        assert!(on_nas.names_volume_of(Path::new(r"\\?\UNC\nas\share\site\index.html")));
        for request in [
            r"\\n%61s\share\site\index.html",
            r"\\?\UNC\n%61s\share\site\index.html",
            r"\\ｎａｓ\share\site\index.html",
            r"\\nas\other\site\index.html",
        ] {
            assert!(!on_nas.names_volume_of(Path::new(request)), "{request}");
            assert_eq!(
                granted_file(Some(&on_nas), Some(Path::new(request))),
                Err(OUTSIDE_GRANT)
            );
        }
        let on_localhost = grant(r"\\localhost\C$\site", r"\\?\UNC\localhost\C$\site");
        assert!(on_localhost.names_volume_of(Path::new(r"\\127.0.0.1\c$\site\index.html")));
        assert!(!on_localhost.names_volume_of(Path::new(r"\\local%68ost\c$\site\index.html")));
    }

    #[test]
    fn the_identity_tooltip_names_the_page_shown_else_the_source() {
        let mut page = url_page(HtmlPageFlags::default());
        assert_eq!(identity_tooltip(&page), "https://example.com/start");
        page.current = Some(page_info(&url("https://example.com/next"), None, false, false));
        assert_eq!(identity_tooltip(&page), "https://example.com/next");
    }

    #[test]
    fn a_changed_theme_reinstalls_and_reloads_only_a_file_page() {
        let palette: Vec<String> = (0..16).map(|slot| format!("#{slot:02x}0000")).collect();
        let dark = HtmlOverlayTheme::new("#101010", "#eeeeee", true, &palette);
        let light = HtmlOverlayTheme::new("#fafafa", "#111111", false, &palette);
        assert_eq!(theme_change(&dark, &dark.clone(), true), ThemeChange::Unchanged);
        assert_eq!(theme_change(&dark, &dark.clone(), false), ThemeChange::Unchanged);
        assert_eq!(theme_change(&dark, &light, true), ThemeChange::ReinstallAndReload);
        assert_eq!(
            theme_change(&dark, &light, false),
            ThemeChange::Reinstall,
            "a URL page gets the new variables at its next load only"
        );
        let recolored = HtmlOverlayTheme::new("#101010", "#eeeeee", true, &[]);
        assert_eq!(
            theme_change(&dark, &recolored, false),
            ThemeChange::Reinstall,
            "a palette change alone is a change"
        );
    }
    #[test]
    fn document_sources_keep_the_original_path_after_text_loads_and_fragments() {
        let path = std::env::temp_dir().join("document.md").to_string_lossy().into_owned();
        for source in [
            HtmlSource::Image { path: path.clone() },
            HtmlSource::Markdown { path: path.clone() },
            HtmlSource::Pdf { path: path.clone() },
        ] {
            let overlay = HtmlOverlay::new(source, HtmlPageFlags::default());
            let blank = url("about:blank#heading");
            assert_eq!(
                page_url(&overlay, Some(&blank), Some(&blank)),
                Url::from_file_path(&path).ok()
            );
        }
        let markdown = HtmlOverlay::new(HtmlSource::Markdown { path }, HtmlPageFlags::default());
        assert!(browser_url(&markdown, None, None).is_none());
        assert!(!strip_items(&markdown, false).unwrap().contains(&StripItem::Files));
    }

    /// The page's one frame is the engine's viewer, no other page's frame is, and a link in it moves the page as a click
    /// in the page would.
    #[test]
    #[cfg(any(target_os = "linux", windows))]
    fn a_pdf_page_alone_shows_the_engines_viewer_in_a_frame() {
        let pdf = HtmlOverlay::new(
            HtmlSource::Pdf {
                path: "/r.pdf".to_owned(),
            },
            HtmlPageFlags::default(),
        );
        let viewer = format!("{PDF_VIEWER}web/viewer.html?file=");
        assert!(is_pdf_viewer_frame(&viewer, &pdf));
        assert!(!is_pdf_viewer_frame("https://example.com/", &pdf));
        assert!(!is_pdf_viewer_frame("chrome-extension://other/index.html", &pdf));
        let own = format!("ngterm-page://{}/pdf/1", pdf.id);
        assert_eq!(is_pdf_viewer_frame(&own, &pdf), cfg!(windows));
        let image = HtmlOverlay::new(
            HtmlSource::Image {
                path: "/r.png".to_owned(),
            },
            HtmlPageFlags::default(),
        );
        assert!(!is_pdf_viewer_frame(&viewer, &image));
        assert!(browser_url(&pdf, None, None).is_none());
        #[cfg(target_os = "linux")]
        assert_eq!(
            page_navigation_action(url("https://example.com/"), DecisionTarget::Frame, true, &pdf).target,
            HtmlNavigationTarget::MainFrame
        );
    }

    /// A Markdown page in a real folder with its link grant.
    fn link_page() -> (tempfile::TempDir, HtmlOverlay) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        std::fs::write(dir.path().join("README.md"), "x").unwrap();
        std::fs::write(dir.path().join("sub/guide.md"), "x").unwrap();
        std::fs::write(dir.path().join("sub/latin1.md"), [b'c', 0xe9]).unwrap();
        let readme = dir.path().join("README.md").to_string_lossy().into_owned();
        let grant = ngterm_core::html::markdown_page::link_grant(&readme, "/nowhere");
        let flags = HtmlPageFlags {
            navigation: true,
            ..HtmlPageFlags::default()
        };
        (
            dir,
            HtmlOverlay::linked(HtmlSource::Markdown { path: readme }, flags, grant),
        )
    }

    fn in_root(page: &HtmlOverlay, name: &str) -> Url {
        let root = Path::new(&page.markdown_links.as_ref().unwrap().root).join(name);
        ngterm_core::html::markdown_link_url(page.id, &root.to_string_lossy()).unwrap()
    }

    /// A link page shows its own file until a followed one commits (upstream's `pageURL` for a page with a grant), and
    /// takes a pending address only within the shown file (upstream's `urlChanged`).
    #[test]
    fn a_link_page_shows_its_committed_file() {
        let (_dir, page) = link_page();
        let readme = in_root(&page, "README.md");
        let guide = in_root(&page, "sub/guide.md");
        let file = |url: &Url| page_url(&page, Some(url), Some(&guide)).and_then(|url| url.to_file_path().ok());
        let root = Path::new(&page.markdown_links.as_ref().unwrap().root).to_path_buf();
        // a file URL cannot spell Windows' `\\?\` prefix, which the grant's real root has
        let shown = |path: PathBuf| Url::from_file_path(path).unwrap().to_file_path().unwrap();
        assert_eq!(file(&readme), Some(shown(root.join("README.md"))));
        assert_eq!(file(&guide), Some(shown(root.join("sub").join("guide.md"))));
        assert_eq!(
            page_url(&page, None, Some(&guide)).and_then(|url| url.to_file_path().ok()),
            Some(PathBuf::from(page.source.text())),
            "before a commit, the page's own file"
        );

        let mut fragment = readme.clone();
        fragment.set_fragment(Some("usage"));
        assert_eq!(
            shown_after_page_change(&page, Some(&readme), Some(&fragment)),
            Some(fragment)
        );
        assert_eq!(
            shown_after_page_change(&page, Some(&readme), Some(&guide)),
            Some(readme.clone())
        );
        let plain = HtmlOverlay::new(page.source.clone(), HtmlPageFlags::default());
        assert_eq!(
            shown_after_page_change(&plain, Some(&readme), Some(&guide)),
            Some(guide.clone())
        );
        let guide_file = shown(root.join("sub").join("guide.md")).to_string_lossy().into_owned();
        assert_eq!(markdown_link_read(guide.as_str(), page.id), Some(guide_file));
        assert_eq!(markdown_link_read(guide.as_str(), uuid::Uuid::new_v4()), None);
    }

    #[test]
    #[cfg(not(target_os = "linux"))]
    fn an_address_loses_its_whole_fragment() {
        assert_eq!(without_fragment("https://example.test/a#b#c"), "https://example.test/a");
        assert_eq!(without_fragment("https://example.test/a"), "https://example.test/a");
    }

    /// Upstream's `reportFailure` for a link page: a failed link over a shown file settles loaded, a failed first load
    /// fails, and nothing pending ends nothing.
    #[test]
    fn a_link_pages_failed_load_keeps_a_shown_file() {
        let mut load = LoadTracker::default();
        assert_eq!(load.failed_over_shown("gone".to_owned()), LoadOutcome::None);
        load.begin();
        assert_eq!(
            load.failed_over_shown("gone".to_owned()),
            LoadOutcome::Failed("gone".to_owned())
        );
        load.begin();
        load.handle(&LoadEvent::Committed);
        load.handle(&LoadEvent::Finished);
        load.handle(&LoadEvent::Started);
        assert_eq!(load.failed_over_shown("gone".to_owned()), LoadOutcome::Loaded);
    }

    /// A Markdown page holds no frame, so `WebKitGTK`'s unnamed frame navigations are its main frame's: a link page's
    /// loads and history steps reach the policy's link rule, which admits main-frame loads only.
    #[test]
    #[cfg(target_os = "linux")]
    fn a_markdown_pages_frame_navigations_are_its_main_frames() {
        let (_dir, page) = link_page();
        let guide = in_root(&page, "sub/guide.md");
        let action = page_navigation_action(guide.clone(), DecisionTarget::Frame, false, &page);
        assert_eq!(action.target, HtmlNavigationTarget::MainFrame);
        assert_eq!(decide(&action, &page), HtmlNavigationDecision::Allow);
        let response = page_navigation_action(guide.clone(), DecisionTarget::SubframeResponse, false, &page);
        assert_eq!(decide(&response, &page), HtmlNavigationDecision::Cancel);
        let file = file_page(Some("/site"), HtmlPageFlags::default());
        let action = page_navigation_action(url("file:///site/a.html"), DecisionTarget::Frame, false, &file);
        assert_eq!(action.target, HtmlNavigationTarget::Subframe);
    }

    /// On an engine that shows a custom protocol's failed read as a document, a link the page's source would refuse
    /// goes nowhere: a missing file, one outside the folder, not Markdown or not UTF-8; other pages' and other addresses
    /// pass.
    #[test]
    #[cfg(any(target_os = "macos", windows))]
    fn a_link_pages_unreadable_link_is_refused_before_it_loads() {
        let (_dir, page) = link_page();
        assert_eq!(link_readable(&page, &in_root(&page, "sub/guide.md")), Ok(()));
        assert!(link_readable(&page, &in_root(&page, "sub/missing.md")).is_err());
        assert_eq!(
            link_readable(&page, &in_root(&page, "../outside.md")),
            Err(super::super::documents::NOT_A_LINKED_FILE.to_owned())
        );
        let latin1 = link_readable(&page, &in_root(&page, "sub/latin1.md")).unwrap_err();
        assert!(latin1.starts_with("not a UTF-8 text file: "), "{latin1}");
        assert!(latin1.ends_with("latin1.md"), "{latin1}");
        assert_eq!(link_readable(&page, &url("https://example.com/x.md")), Ok(()));
        let plain = HtmlOverlay::new(page.source.clone(), HtmlPageFlags::default());
        assert_eq!(link_readable(&plain, &in_root(&page, "sub/missing.md")), Ok(()));
        let grant = page.markdown_links.clone().unwrap();
        let replica = HtmlOverlay::linked(
            HtmlSource::Replica {
                path: grant.path.clone(),
                content: ngterm_core::html::ReplicaContent::Markdown,
            },
            page.flags,
            Some(grant.clone()),
        );
        let missing = ngterm_core::html::replica_file_url(replica.id, &format!("{}/sub/missing.md", grant.root));
        assert_eq!(
            link_readable(&replica, &missing.unwrap()),
            Ok(()),
            "the origin judges its own files"
        );
    }

    /// A Markdown link page shown for another machine reports the file it last committed by that machine's path, its own
    /// file before that, and reads only its own page's addresses.
    #[test]
    fn a_replica_link_page_shows_and_reads_the_origins_paths() {
        let grant = ngterm_core::html::markdown_page::MarkdownLinkGrant {
            path: "/nowhere/docs/README.md".to_owned(),
            root: "/nowhere/docs".to_owned(),
        };
        let page = HtmlOverlay::linked(
            HtmlSource::Replica {
                path: grant.path.clone(),
                content: ngterm_core::html::ReplicaContent::Markdown,
            },
            HtmlPageFlags {
                navigation: true,
                ..HtmlPageFlags::default()
            },
            Some(grant.clone()),
        );
        let guide = ngterm_core::html::replica_file_url(page.id, "/nowhere/docs/sub/guide.md").unwrap();
        let reported = |shown: Option<&Url>| page_url(&page, shown, Some(&guide)).map(|url| file_path(&url));
        assert_eq!(reported(Some(&guide)).as_deref(), Some("/nowhere/docs/sub/guide.md"));
        assert_eq!(reported(None).as_deref(), Some("/nowhere/docs/README.md"));
        assert_eq!(
            replica_read(guide.as_str(), page.id, &grant.root).as_deref(),
            Some("/nowhere/docs/sub/guide.md")
        );
        assert_eq!(replica_read(guide.as_str(), uuid::Uuid::new_v4(), &grant.root), None);
    }

    /// A Markdown link page shown for a Windows machine reports the file it shows on any host, so its history and
    /// identity reach the model.
    #[test]
    fn a_windows_replica_link_page_reports_its_file_on_any_host() {
        for (root, windows, posix) in [
            (r"C:\docs", r"C:\docs", "/C:/docs"),
            (r"\\server\share\docs", r"\\server\share\docs", "/server/share/docs"),
            (r"\\?\C:\docs", r"C:\docs", "/?/C:/docs"),
        ] {
            let grant = ngterm_core::html::markdown_page::MarkdownLinkGrant {
                path: format!(r"{root}\README.md"),
                root: root.to_owned(),
            };
            let page = HtmlOverlay::linked(
                HtmlSource::Replica {
                    path: grant.path.clone(),
                    content: ngterm_core::html::ReplicaContent::Markdown,
                },
                HtmlPageFlags {
                    navigation: true,
                    ..HtmlPageFlags::default()
                },
                Some(grant.clone()),
            );
            let guide = ngterm_core::html::replica_file_url(page.id, &format!(r"{root}\sub\guide.md")).unwrap();
            let shown = page_url(&page, Some(&guide), Some(&guide)).map(|url| file_path(&url));
            let own = page_url(&page, None, None).map(|url| file_path(&url));
            let (folder, separator) = if cfg!(windows) { (windows, r"\") } else { (posix, "/") };
            assert_eq!(
                shown,
                Some(format!("{folder}{separator}sub{separator}guide.md")),
                "{root}"
            );
            assert_eq!(own, Some(format!("{folder}{separator}README.md")), "{root}");
        }
    }
}
