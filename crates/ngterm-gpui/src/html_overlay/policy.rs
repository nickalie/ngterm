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

#[cfg(target_os = "linux")]
use ngterm_core::html::{HtmlNavigationAction, HtmlNavigationTarget, REPLICA_SCHEME};
use ngterm_core::html::{HtmlOverlay, HtmlPageKind, markdown_link_path, replica_url_of, strictly_inside, volume};
#[cfg(target_os = "linux")]
use ngterm_wpe_client::TEXT_SCHEME;
use url::Url;

pub use ngterm_core::html::viewer::{
    LoadEvent, LoadOutcome, LoadTracker, NOT_THIS_PAGE, StripItem, ThemeChange, browser_url, identity_tooltip,
    needs_report, page_info, page_url, replica_read, shown_after_page_change, strip_items, theme_change,
};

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

#[cfg(target_os = "linux")]
/// Whether `uri` reads the replica scheme, which a page shown for another machine loads from.
#[must_use]
pub fn is_replica_uri(uri: &str) -> bool {
    uri.strip_prefix(REPLICA_SCHEME)
        .is_some_and(|rest| rest.starts_with(':'))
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
    if !replica_url_of(url, overlay.id) || matches!(overlay.source, ngterm_core::html::HtmlSource::Replica { .. }) {
        return Ok(());
    }
    let file = markdown_link_path(url)
        .and_then(|path| ngterm_core::html::markdown_page::linked_document(&path, grant))
        .ok_or_else(|| super::documents::NOT_A_LINKED_FILE.to_owned())?;
    ngterm_core::html::documents::check_markdown_text(Path::new(&file))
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
    use ngterm_core::html::HtmlSource;
    use ngterm_core::html::navigation::file_path;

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
}
