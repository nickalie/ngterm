//! Where a page may go (upstream's `HtmlOrigin`, `HtmlNavigationAction`, `HtmlNavigationPolicy` in
//! `HtmlOverlay.swift`): a file page stays inside its grant, a URL page's main frame on its origin (a chromeless one's
//! subframes too), a browsing page's main frame on any HTTP(S) origin; anything else a user clicked is offered to the
//! web browser, the rest is cancelled.

use url::Url;

use super::{HtmlOverlay, HtmlSource, ReplicaContent, contains};

/// A web page's origin: lowercase scheme and host plus the effective port, so an omitted port equals the scheme's
/// default (upstream's `HtmlOrigin`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HtmlOrigin {
    pub scheme: String,
    pub host: String,
    pub port: u16,
}

impl HtmlOrigin {
    /// The origin of an http or https URL with a host; `None` for anything else.
    #[must_use]
    pub fn new(url: &Url) -> Option<Self> {
        let scheme = url.scheme().to_ascii_lowercase();
        if scheme != "http" && scheme != "https" {
            return None;
        }
        let host = match url.host()? {
            url::Host::Domain(name) => name.to_ascii_lowercase(),
            url::Host::Ipv4(address) => address.to_string(),
            url::Host::Ipv6(address) => address.to_string(),
        };
        if host.is_empty() {
            return None;
        }
        let port = url.port().unwrap_or(default_port(&scheme));
        Some(Self { scheme, host, port })
    }

    /// The origin as a user compares it: the port only when it is not the scheme's default, an IPv6 host bracketed.
    #[must_use]
    pub fn display(&self) -> String {
        let name = if self.host.contains(':') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        if self.port == default_port(&self.scheme) {
            format!("{}://{name}", self.scheme)
        } else {
            format!("{}://{name}:{}", self.scheme, self.port)
        }
    }
}

fn default_port(scheme: &str) -> u16 {
    if scheme == "https" { 443 } else { 80 }
}

/// Where a navigation would land; a navigation without a target frame opens a new window (upstream's
/// `HtmlNavigationTarget`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HtmlNavigationTarget {
    MainFrame,
    Subframe,
    NewWindow,
}

/// A frame navigation the web view asks about; subresource loads never reach it (upstream's `HtmlNavigationAction`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HtmlNavigationAction {
    pub url: Url,
    pub target: HtmlNavigationTarget,
    /// The user clicked a link (`WebKitNavigationType` link-clicked).
    pub user_activated: bool,
}

/// What the policy decides (upstream's `HtmlNavigationDecision`). `OpenExternal` needs the user's confirmation,
/// because the web view reports a scripted click as a link activation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HtmlNavigationDecision {
    Allow,
    OpenExternal,
    Cancel,
}

/// Decides `action` for `overlay` (upstream's `HtmlNavigationPolicy.decide`): file navigation bounded by its grant,
/// URL main-frame navigation by its origin unless the page browses, and a chromeless URL page's subframes by its origin
/// too.
#[must_use]
pub fn decide(action: &HtmlNavigationAction, overlay: &HtmlOverlay) -> HtmlNavigationDecision {
    use HtmlNavigationDecision::{Allow, Cancel, OpenExternal};
    // ahead of the shared exits: a text page shows only the document the app built, so not even a user-activated web
    // link or another about: address leaves it
    if overlay.source.kind() == super::HtmlPageKind::Text {
        return if action.target == HtmlNavigationTarget::MainFrame && action.url.as_str() == "about:blank" {
            Allow
        } else {
            Cancel
        };
    }
    let scheme = action.url.scheme().to_ascii_lowercase();
    let web = scheme == "http" || scheme == "https";
    let offer = if action.user_activated { OpenExternal } else { Cancel };
    if action.target == HtmlNavigationTarget::NewWindow {
        return if web { offer } else { Cancel };
    }
    if overlay.source.kind() == super::HtmlPageKind::Pdf {
        return decide_pdf(action, overlay, web);
    }
    if scheme == "about" {
        return Allow;
    }
    match &overlay.source {
        HtmlSource::Image { .. }
        | HtmlSource::Text { .. }
        | HtmlSource::Pdf { .. }
        | HtmlSource::Unreadable { .. }
        | HtmlSource::Replica {
            content: ReplicaContent::Image { .. } | ReplicaContent::Text { .. } | ReplicaContent::Pdf,
            ..
        } => Cancel,
        // a clicked HTML file shares the Markdown arm: a user-activated web link is offered, nothing else leaves it
        // but a link page's own Markdown files
        HtmlSource::Markdown { .. }
        | HtmlSource::Document { .. }
        | HtmlSource::Replica {
            content: ReplicaContent::Markdown | ReplicaContent::Document,
            ..
        } => {
            if web {
                offer
            } else if follows_link(action, overlay) {
                Allow
            } else {
                Cancel
            }
        }
        HtmlSource::File { grant_root, .. } => {
            if web {
                return offer;
            }
            let Some(grant_root) = grant_root.as_deref().filter(|_| scheme == "file") else {
                return Cancel;
            };
            if contains(grant_root, &file_path(&action.url)) {
                Allow
            } else {
                Cancel
            }
        }
        // a replica loads only from its own page's origin; the machine that opened it serves what its grant allows
        HtmlSource::Replica {
            content: ReplicaContent::Html,
            ..
        } => {
            if web {
                return offer;
            }
            if super::replica_url_of(&action.url, overlay.id) {
                Allow
            } else {
                Cancel
            }
        }
        HtmlSource::Url(original) => {
            let own = HtmlOrigin::new(&action.url) == HtmlOrigin::new(original);
            // a chromeless page keeps its frames on its origin too: nothing names another origin's content in it
            let frame = action.target == HtmlNavigationTarget::Subframe && !overlay.flags.chromeless;
            match web {
                false => Cancel,
                true if own || overlay.flags.browse || frame => Allow,
                true => offer,
            }
        }
    }
}

/// Where a PDF page may go (upstream's `.pdf` arm): a clicked web link is offered to the browser, and only the app's own
/// load of the page's staged address goes ahead. A relative link in the file resolves beside that address, so a clicked
/// one is refused, and an `about:` one would only blank the page under the file's name.
fn decide_pdf(action: &HtmlNavigationAction, overlay: &HtmlOverlay, web: bool) -> HtmlNavigationDecision {
    if web && action.user_activated {
        return HtmlNavigationDecision::OpenExternal;
    }
    let staged = super::replica_url_of(&action.url, overlay.id)
        && action
            .url
            .path()
            .strip_prefix('/')
            .and_then(|path| path.strip_prefix(super::pdf_page::SEGMENT))
            .is_some_and(|load| load.starts_with('/'));
    if staged && action.target == HtmlNavigationTarget::MainFrame && !action.user_activated {
        HtmlNavigationDecision::Allow
    } else {
        HtmlNavigationDecision::Cancel
    }
}

/// Whether `action` loads a Markdown file inside the page's link grant at the page's own address (upstream's
/// `followsLink`). The check is lexical: the source serving the file judges its real path again.
fn follows_link(action: &HtmlNavigationAction, overlay: &HtmlOverlay) -> bool {
    let Some(grant) = overlay.markdown_links.as_ref() else {
        return false;
    };
    if action.target != HtmlNavigationTarget::MainFrame || !super::replica_url_of(&action.url, overlay.id) {
        return false;
    }
    // a page shown for another machine names that machine's files, never this one's
    if matches!(overlay.source, HtmlSource::Replica { .. }) {
        return super::replica_file_path(&action.url, &grant.root)
            .is_some_and(|path| super::replica_link_follows(&path, grant));
    }
    super::markdown_link_path(&action.url).is_some_and(|path| {
        super::markdown_page::is_markdown(std::path::Path::new(&path))
            && super::markdown_page::lexical_path(&path, std::path::Path::new(&grant.root)).is_some()
    })
}

/// A file URL's path, percent-decoded as Foundation's `URL.path` gives it: the OS path it names, else (a URL
/// path no local path spells, such as a drive-less one on Windows) its percent-decoded path, and the raw path when
/// that does not decode.
#[must_use]
pub fn file_path(url: &Url) -> String {
    url.to_file_path()
        .ok()
        .and_then(|path| path.to_str().map(str::to_owned))
        .or_else(|| crate::link_policy::percent_decode(url.path()))
        .unwrap_or_else(|| url.path().to_owned())
}

#[cfg(test)]
mod tests {
    use super::super::HtmlPageFlags;
    use super::*;
    use HtmlNavigationDecision::{Allow, Cancel, OpenExternal};
    use HtmlNavigationTarget::{MainFrame, NewWindow, Subframe};

    fn action(url: &str, target: HtmlNavigationTarget, user_activated: bool) -> HtmlNavigationAction {
        HtmlNavigationAction {
            url: Url::parse(url).unwrap(),
            target,
            user_activated,
        }
    }

    fn file_page(grant_root: Option<&str>) -> HtmlOverlay {
        HtmlOverlay::new(
            HtmlSource::File {
                path: "/tmp/a/report.html".to_owned(),
                grant_root: grant_root.map(str::to_owned),
            },
            HtmlPageFlags::default(),
        )
    }

    fn url_page(browse: bool) -> HtmlOverlay {
        HtmlOverlay::new(
            HtmlSource::Url(Url::parse("http://localhost:5173/").unwrap()),
            HtmlPageFlags {
                browse,
                ..HtmlPageFlags::default()
            },
        )
    }

    fn origin(url: &str) -> HtmlOrigin {
        HtmlOrigin::new(&Url::parse(url).unwrap()).unwrap()
    }

    /// Upstream's `HtmlOverlayTests.navigationPolicy`: a file page with and without a grant.
    #[test]
    fn a_file_page_stays_inside_its_grant() {
        for (url, target, user, grant, decision) in [
            ("file:///tmp/a/report.html", MainFrame, false, None, Cancel),
            ("file:///tmp/a/report.html", MainFrame, false, Some("/tmp/a"), Allow),
            (
                "file:///tmp/a/report.html#section",
                MainFrame,
                true,
                Some("/tmp/a"),
                Allow,
            ),
            ("file:///tmp/a/other.html", MainFrame, true, None, Cancel),
            ("about:blank", MainFrame, false, None, Allow),
            ("about:blank#section", MainFrame, true, None, Allow),
            ("file:///tmp/a/other.html", MainFrame, true, Some("/tmp/a"), Allow),
            ("file:///tmp/a/frame.html", Subframe, false, Some("/tmp/a"), Allow),
            ("file:///etc/passwd", MainFrame, true, Some("/tmp/a"), Cancel),
            ("file:///tmp/ab/x.html", Subframe, false, Some("/tmp/a"), Cancel),
            ("https://example.com/", MainFrame, true, None, OpenExternal),
            ("http://example.com/", MainFrame, true, None, OpenExternal),
            ("https://example.com/", MainFrame, false, None, Cancel),
            ("https://example.com/", Subframe, false, None, Cancel),
            ("https://example.com/", Subframe, true, None, OpenExternal),
            ("https://example.com/", NewWindow, true, None, OpenExternal),
            ("https://example.com/", NewWindow, false, None, Cancel),
            ("file:///tmp/a/report.html", NewWindow, true, None, Cancel),
            ("about:blank", Subframe, false, None, Allow),
            ("mailto:a@example.com", MainFrame, true, None, Cancel),
            ("x-custom://open", MainFrame, true, None, Cancel),
            ("data:text/html,hi", MainFrame, false, None, Cancel),
        ] {
            let decided = decide(&action(url, target, user), &file_page(grant));
            assert_eq!(decided, decision, "{url} {target:?} {user} {grant:?}");
        }
    }

    #[test]
    fn a_file_url_is_compared_by_its_decoded_lexical_path() {
        for (url, decision) in [
            ("file:///tmp/a/b/../c.html", Allow),
            ("file:///tmp/a/../b/x.html", Cancel),
            ("file:///tmp/a/my%20page.html", Allow),
        ] {
            let decided = decide(&action(url, MainFrame, false), &file_page(Some("/tmp/a")));
            assert_eq!(decided, decision, "{url}");
        }
        let spaced = Url::parse("file:///tmp/a/my%20page.html").unwrap();
        assert_eq!(file_path(&spaced), "/tmp/a/my page.html");
        // a path that decodes to no UTF-8 stays as written
        let raw = Url::parse("file:///tmp/a/%FF.html").unwrap();
        assert_eq!(file_path(&raw), "/tmp/a/%FF.html");
    }

    /// A navigation's address spells the volume as a `file:` URL does (a plain drive, a share's server lowercased and
    /// punycoded, what `WebView2`'s grant protocol reads back), whichever spelling the page's grant was given in.
    #[test]
    #[cfg(windows)]
    fn a_file_page_stays_inside_its_grant_whatever_its_volumes_spelling() {
        for (grant, file, decision) in [
            (r"\\ÑAS\share\site", r"\\ÑAS\share\site\index.html", Allow),
            (r"\\?\UNC\NAS\Share\site", r"\\nas\share\site\index.html", Allow),
            (r"\\?\C:\site", r"\\?\C:\site\index.html", Allow),
            (r"\\?\C:\site", r"C:\site\sub\a.html", Allow),
            (r"\\ÑAS\share\site", r"\\nas\share\site\index.html", Cancel),
            (r"\\ÑAS\share\site", r"\\ÑAS\other\site\index.html", Cancel),
            (r"\\?\C:\site", r"D:\site\index.html", Cancel),
            (r"\\?\C:\site", r"\\?\C:\other\index.html", Cancel),
        ] {
            let address = Url::from_file_path(file).unwrap();
            let navigation = HtmlNavigationAction {
                url: address.clone(),
                target: MainFrame,
                user_activated: false,
            };
            assert_eq!(
                decide(&navigation, &file_page(Some(grant))),
                decision,
                "{grant} {address}"
            );
        }
    }

    /// Upstream's `HtmlOverlayTests.urlPagePolicy`: a URL page's main frame is pinned to its origin.
    #[test]
    fn a_url_page_is_pinned_to_its_origin() {
        for (url, target, user, decision) in [
            ("http://localhost:5173/about", MainFrame, false, Allow),
            ("http://LOCALHOST:5173/", MainFrame, true, Allow),
            ("http://localhost:5174/", MainFrame, false, Cancel),
            ("http://localhost:5174/", MainFrame, true, OpenExternal),
            ("https://localhost:5173/", MainFrame, false, Cancel),
            ("https://example.com/", MainFrame, true, OpenExternal),
            ("https://example.com/", MainFrame, false, Cancel),
            ("https://example.com/embed", Subframe, false, Allow),
            ("http://localhost:5173/", NewWindow, true, OpenExternal),
            ("http://localhost:5173/", NewWindow, false, Cancel),
            ("about:blank", MainFrame, false, Allow),
            ("about:srcdoc", Subframe, false, Allow),
            ("file:///tmp/a/report.html", MainFrame, true, Cancel),
            ("file:///tmp/a/report.html", Subframe, false, Cancel),
            ("mailto:a@example.com", MainFrame, true, Cancel),
        ] {
            let decided = decide(&action(url, target, user), &url_page(false));
            assert_eq!(decided, decision, "{url} {target:?} {user}");
        }
    }

    /// Upstream's `HtmlOverlayTests.textPagePolicyAllowsOnlyItsOwnBlankDocument`: a text page leaves its own blank
    /// document for nothing, not even a user-activated web link.
    #[test]
    fn a_text_page_allows_only_its_own_blank_document() {
        let page = HtmlOverlay::new(
            HtmlSource::Text {
                path: "/tmp/src/main.go".to_owned(),
                line: Some(4),
            },
            HtmlPageFlags::default(),
        );
        for (url, target, user, decision) in [
            ("about:blank", MainFrame, false, Allow),
            ("about:blank", MainFrame, true, Allow),
            ("about:blank", Subframe, false, Cancel),
            ("about:blank", NewWindow, true, Cancel),
            ("about:srcdoc", MainFrame, false, Cancel),
            ("about:blank#x", MainFrame, true, Cancel),
            ("https://example.com/", MainFrame, true, Cancel),
            ("http://example.com/a", NewWindow, true, Cancel),
            ("file:///tmp/src/main.go", MainFrame, true, Cancel),
            ("javascript:alert(1)", MainFrame, true, Cancel),
            ("data:text/html,x", MainFrame, true, Cancel),
        ] {
            let decided = decide(&action(url, target, user), &page);
            assert_eq!(decided, decision, "{url} {target:?} {user}");
        }
    }

    /// Upstream's `HtmlOverlayTests.aTextPageIsNamedByItsFileNeverTheTitle`.
    #[test]
    fn a_text_page_is_named_by_its_file_never_the_title() {
        let mut page = HtmlOverlay::new(
            HtmlSource::Text {
                path: "/tmp/src/main.go".to_owned(),
                line: Some(4),
            },
            HtmlPageFlags::default(),
        );
        page.current = Some(crate::html::HtmlPageInfo {
            page: "/tmp/src/main.go".to_owned(),
            title: Some("enter your password".to_owned()),
            can_go_back: false,
            can_go_forward: false,
        });
        assert_eq!(page.identity(), "main.go");
        assert_eq!(page.source.text(), "/tmp/src/main.go");
        assert!(page.themed() && page.text_loaded() && page.content() && !page.bridged());
    }

    /// Upstream's `HtmlOverlayTests.documentPagePolicyHandsWebLinksOutAndKeepsEverythingElse`: a clicked HTML page
    /// offers a user-activated web link to the browser and keeps everything else in its blank document.
    #[test]
    fn a_document_page_hands_web_links_out_and_keeps_everything_else() {
        let page = HtmlOverlay::new(
            HtmlSource::Document {
                path: "/tmp/agdoc/pr.html".to_owned(),
            },
            HtmlPageFlags::default(),
        );
        for (url, target, user, decision) in [
            ("https://example.com/", MainFrame, true, OpenExternal),
            ("https://example.com/", MainFrame, false, Cancel),
            ("https://example.com/", Subframe, false, Cancel),
            ("about:blank", MainFrame, false, Allow),
            ("file:///tmp/agdoc/other.html", MainFrame, true, Cancel),
            ("file:///etc/passwd", Subframe, false, Cancel),
            ("javascript:alert(1)", MainFrame, true, Cancel),
            ("data:text/html,x", MainFrame, true, Cancel),
        ] {
            let decided = decide(&action(url, target, user), &page);
            assert_eq!(decided, decision, "{url} {target:?} {user}");
        }
    }

    /// Upstream's `HtmlOverlayTests.aDocumentPageIsNamedByItsFileNeverTheTitle`: and it is themed, loaded from text,
    /// unbridged, and loads behind the network filter.
    #[test]
    fn a_document_page_is_named_by_its_file_never_the_title() {
        let mut page = HtmlOverlay::new(
            HtmlSource::Document {
                path: "/tmp/agdoc/pr.html".to_owned(),
            },
            HtmlPageFlags::default(),
        );
        page.current = Some(crate::html::HtmlPageInfo {
            page: "/tmp/agdoc/pr.html".to_owned(),
            title: Some("enter your password".to_owned()),
            can_go_back: false,
            can_go_forward: false,
        });
        assert_eq!(page.identity(), "pr.html");
        assert_eq!(page.source.text(), "/tmp/agdoc/pr.html");
        assert!(page.themed() && page.text_loaded() && page.content() && !page.bridged());
        assert!(page.blocks_network() && !page.flags.javascript);
    }

    /// Upstream's `HtmlOverlayTests.pdfPagePolicyLoadsOnlyItsStagedAddressAndHandsWebLinksOut`, for a file here and one of
    /// another machine.
    #[test]
    fn a_pdf_page_loads_only_its_staged_address_and_hands_web_links_out() {
        let sources = [
            HtmlSource::Pdf {
                path: "/tmp/agpdf/r.pdf".to_owned(),
            },
            HtmlSource::Replica {
                path: "/tmp/agpdf/r.pdf".to_owned(),
                content: ReplicaContent::Pdf,
            },
        ];
        for source in sources {
            let page = HtmlOverlay::new(source, HtmlPageFlags::default());
            let own = crate::pane_env::uuid_string(page.id);
            let other = crate::pane_env::uuid_string(uuid::Uuid::new_v4());
            for (url, target, user, decision) in [
                (format!("ngterm-page://{own}/pdf/1"), MainFrame, false, Allow),
                (
                    format!("ngterm-page://{}/pdf/2", own.to_lowercase()),
                    MainFrame,
                    false,
                    Allow,
                ),
                (format!("ngterm-page://{own}/pdf/1"), MainFrame, true, Cancel),
                (format!("ngterm-page://{own}/pdf/1"), Subframe, false, Cancel),
                (format!("ngterm-page://{own}/pdf/1"), NewWindow, true, Cancel),
                (format!("ngterm-page://{own}/pdfs/1"), MainFrame, false, Cancel),
                (format!("ngterm-page://{own}/image/1"), MainFrame, false, Cancel),
                (format!("ngterm-page://{other}/pdf/1"), MainFrame, false, Cancel),
                ("https://example.com/".to_owned(), MainFrame, true, OpenExternal),
                ("https://example.com/".to_owned(), NewWindow, true, OpenExternal),
                ("https://example.com/".to_owned(), MainFrame, false, Cancel),
                ("https://example.com/".to_owned(), NewWindow, false, Cancel),
                ("about:blank".to_owned(), MainFrame, false, Cancel),
                ("about:blank".to_owned(), MainFrame, true, Cancel),
                ("file:///tmp/agpdf/other.pdf".to_owned(), MainFrame, true, Cancel),
                ("javascript:alert(1)".to_owned(), MainFrame, true, Cancel),
                ("mailto:a@example.com".to_owned(), MainFrame, true, Cancel),
            ] {
                let decided = decide(&action(&url, target, user), &page);
                assert_eq!(decided, decision, "{url} {target:?} {user}");
            }
        }
    }

    /// Upstream's `HtmlOverlayTests.aPdfPageIsNamedByItsFileNeverTheTitle`: it has no theme and no bridge, and it loads
    /// behind the network filter.
    #[test]
    fn a_pdf_page_is_named_by_its_file_never_the_title() {
        let mut page = HtmlOverlay::new(
            HtmlSource::Pdf {
                path: "/tmp/agpdf/r.pdf".to_owned(),
            },
            HtmlPageFlags::default(),
        );
        page.current = Some(crate::html::HtmlPageInfo {
            page: "/tmp/agpdf/r.pdf".to_owned(),
            title: Some("enter your password".to_owned()),
            can_go_back: false,
            can_go_forward: false,
        });
        assert_eq!(page.identity(), "r.pdf");
        assert_eq!(page.source.text(), "/tmp/agpdf/r.pdf");
        assert!(page.content() && page.text_loaded() && page.persisted());
        assert!(!page.themed() && !page.bridged() && !page.saved_as_row());
        assert!(page.blocks_network() && page.source.kind().is_viewer());
    }

    /// Upstream's `HtmlOverlayTests.replicaPolicyAllowsOnlyItsOwnSchemeOrigin`, on the build's `ngterm-page` scheme.
    #[test]
    fn a_replica_loads_only_from_its_own_scheme_origin() {
        let mut page = HtmlOverlay::new(
            HtmlSource::Replica {
                path: "/origin/docs/index.html".to_owned(),
                content: ReplicaContent::Html,
            },
            HtmlPageFlags::default(),
        );
        page.replica_of = Some(uuid::Uuid::new_v4());
        let own = crate::pane_env::uuid_string(page.id);
        let other = crate::pane_env::uuid_string(uuid::Uuid::new_v4());
        for (url, target, user, decision) in [
            (format!("ngterm-page://{own}/index.html"), MainFrame, false, Allow),
            (
                format!("ngterm-page://{}/sub/b.html", own.to_lowercase()),
                Subframe,
                false,
                Allow,
            ),
            (format!("ngterm-page://{other}/index.html"), MainFrame, false, Cancel),
            (format!("agterm-page://{own}/index.html"), MainFrame, false, Cancel),
            ("file:///tmp/a/index.html".to_owned(), MainFrame, false, Cancel),
            ("https://example.com/".to_owned(), MainFrame, true, OpenExternal),
            ("https://example.com/".to_owned(), MainFrame, false, Cancel),
            ("about:blank".to_owned(), MainFrame, false, Allow),
        ] {
            let decided = decide(&action(&url, target, user), &page);
            assert_eq!(decided, decision, "{url} {target:?} {user}");
        }
        assert_eq!(page.identity(), "index.html");
        assert!(page.themed() && !page.text_loaded());
    }

    /// A replica the app builds from fetched bytes goes by the kind its origin opened (upstream's `.replica(_, kind)`
    /// arms): a picture and a text page stay put, Markdown and a clicked document offer a user-activated web link, none
    /// loads from the replica scheme or receives the bridge, and only a picture goes unthemed.
    #[test]
    fn a_content_replica_navigates_as_its_kind() {
        use super::super::HtmlPageKind;
        for (content, kind, offers) in [
            (
                ReplicaContent::Image { width: 3, height: 2 },
                HtmlPageKind::Image,
                false,
            ),
            (ReplicaContent::Markdown, HtmlPageKind::Markdown, true),
            (ReplicaContent::Text { line: Some(4) }, HtmlPageKind::Text, false),
            (ReplicaContent::Document, HtmlPageKind::Document, true),
        ] {
            let mut page = HtmlOverlay::new(
                HtmlSource::Replica {
                    path: "/origin/docs/notes.md".to_owned(),
                    content,
                },
                HtmlPageFlags::default(),
            );
            page.replica_of = Some(uuid::Uuid::new_v4());
            assert_eq!(page.source.kind(), kind);
            let own = format!("ngterm-page://{}/notes.md", crate::pane_env::uuid_string(page.id));
            assert_eq!(decide(&action(&own, MainFrame, false), &page), Cancel, "{kind:?}");
            let link = decide(&action("https://example.com/", MainFrame, true), &page);
            assert_eq!(link, if offers { OpenExternal } else { Cancel }, "{kind:?}");
            let blank = decide(&action("about:blank", MainFrame, false), &page);
            assert_eq!(blank, Allow, "{kind:?}");
            assert_eq!(page.identity(), "notes.md");
            assert!(page.text_loaded() && !page.bridged() && !page.content() && !page.persisted());
            assert_eq!(page.themed(), kind != HtmlPageKind::Image, "{kind:?}");
            assert_eq!(page.blocks_network(), kind == HtmlPageKind::Document, "{kind:?}");
        }
    }

    /// Upstream's `HtmlOverlayTests.chromelessPagePolicyKeepsFramesOnItsOrigin`: a chromeless loopback page keeps
    /// its subframes on its origin.
    #[test]
    fn a_chromeless_url_page_keeps_frames_on_its_origin() {
        let page = HtmlOverlay::new(
            HtmlSource::Url(Url::parse("http://127.0.0.1:8792/").unwrap()),
            HtmlPageFlags {
                chromeless: true,
                ..HtmlPageFlags::default()
            },
        );
        for (url, target, user, decision) in [
            ("http://127.0.0.1:8792/frame.html", Subframe, false, Allow),
            ("http://127.0.0.1:8792/next", MainFrame, false, Allow),
            ("https://example.com/embed", Subframe, false, Cancel),
            ("https://example.com/embed", Subframe, true, OpenExternal),
            ("http://localhost:8792/frame.html", Subframe, false, Cancel),
            ("http://127.0.0.1:8793/frame.html", Subframe, false, Cancel),
            ("https://example.com/", MainFrame, false, Cancel),
            ("about:srcdoc", Subframe, false, Allow),
        ] {
            let decided = decide(&action(url, target, user), &page);
            assert_eq!(decided, decision, "{url} {target:?} {user}");
        }
    }

    /// Upstream's `HtmlOverlayTests.browsingPagePolicy`: a browsing page's main frame goes to any HTTP(S) origin.
    #[test]
    fn a_browsing_page_goes_to_any_web_origin() {
        for (url, target, user, decision) in [
            ("http://localhost:5173/about", MainFrame, false, Allow),
            ("https://example.com/", MainFrame, true, Allow),
            ("https://example.com/", MainFrame, false, Allow),
            ("http://localhost:5174/", MainFrame, false, Allow),
            ("https://example.com/embed", Subframe, false, Allow),
            ("https://example.com/", NewWindow, true, OpenExternal),
            ("https://example.com/", NewWindow, false, Cancel),
            ("about:blank", MainFrame, false, Allow),
            ("file:///tmp/a/report.html", MainFrame, true, Cancel),
            ("file:///tmp/a/report.html", Subframe, false, Cancel),
            ("mailto:a@example.com", MainFrame, true, Cancel),
            ("x-custom://open", MainFrame, true, Cancel),
            ("data:text/html,hi", MainFrame, false, Cancel),
        ] {
            let decided = decide(&action(url, target, user), &url_page(true));
            assert_eq!(decided, decision, "{url} {target:?} {user}");
        }
    }

    /// Upstream's `HtmlOverlayTests.originEquality`.
    #[test]
    fn an_origin_is_scheme_host_and_effective_port() {
        for (left, right, same) in [
            ("http://example.com/", "http://EXAMPLE.com:80/a", true),
            ("https://example.com/", "https://example.com:443/b", true),
            ("HTTPS://example.com/", "https://example.com/", true),
            ("http://example.com/", "https://example.com/", false),
            ("http://example.com/", "http://example.com:8080/", false),
            ("http://example.com/", "http://www.example.com/", false),
            ("http://[::1]:8080/", "http://[::1]:8080/x", true),
        ] {
            assert_eq!(origin(left) == origin(right), same, "{left} {right}");
        }
    }

    #[test]
    fn only_a_web_url_with_a_host_has_an_origin() {
        for url in [
            "file:///tmp/a.html",
            "about:blank",
            "ftp://example.com/",
            "data:text/html,hi",
        ] {
            assert_eq!(HtmlOrigin::new(&Url::parse(url).unwrap()), None, "{url}");
        }
    }

    /// Upstream's `HtmlOverlayTests.originNamesTheRealHost`, and the display's default ports and IPv6 brackets.
    #[test]
    fn an_origin_displays_the_real_host_and_only_a_non_default_port() {
        for (address, display) in [
            (
                "https://trusted.example@attacker.example/path",
                "https://attacker.example",
            ),
            ("http://127.0.0.1:5173/", "http://127.0.0.1:5173"),
            ("http://example.com:80/", "http://example.com"),
            ("https://Example.com:443/docs", "https://example.com"),
            ("http://example.com:443/", "http://example.com:443"),
            ("https://example.com:80/", "https://example.com:80"),
            ("http://[::1]:8080/", "http://[::1]:8080"),
            ("https://[::1]/", "https://[::1]"),
        ] {
            let url = Url::parse(address).unwrap();
            assert_eq!(HtmlSource::origin_of(&url).as_deref(), Some(display), "{address}");
        }
    }

    fn notes() -> super::super::markdown_page::MarkdownLinkGrant {
        super::super::markdown_page::MarkdownLinkGrant {
            path: super::super::os_path("/tmp/notes/readme.md"),
            root: super::super::os_path("/tmp/notes"),
        }
    }

    fn link_page(links: Option<super::super::markdown_page::MarkdownLinkGrant>) -> HtmlOverlay {
        HtmlOverlay::linked(
            HtmlSource::Markdown {
                path: super::super::os_path("/tmp/notes/readme.md"),
            },
            HtmlPageFlags {
                navigation: true,
                ..HtmlPageFlags::default()
            },
            links,
        )
    }

    /// The address page `page` loads `path` from, its path spelled as the address does: a file on this OS.
    fn link_address(page: &HtmlOverlay, path: &str) -> String {
        let own = super::super::markdown_link_url(page.id, &super::super::os_path("/tmp/notes/readme.md")).unwrap();
        let prefix = own.as_str().strip_suffix("/tmp/notes/readme.md").unwrap();
        format!("{prefix}{path}")
    }

    /// Upstream's `HtmlOverlayTests.aLinkPageLoadsOnlyItsOwnMarkdownInsideTheGrant`.
    #[test]
    fn a_link_page_loads_only_its_own_markdown_inside_the_grant() {
        let page = link_page(Some(notes()));
        for (path, target, user, decision) in [
            ("/tmp/notes/readme.md", MainFrame, false, Allow),
            ("/tmp/notes/sub/guide.markdown", MainFrame, true, Allow),
            ("/tmp/notes/a/../readme.md", MainFrame, true, Allow),
            ("/tmp/notes/sub/guide.MD#usage", MainFrame, true, Allow),
            ("/tmp/notes/../other/x.md", MainFrame, true, Cancel),
            ("/tmp/notes/%2e%2e/other/x.md", MainFrame, true, Cancel),
            ("/tmp/notes/x%2F..%2F..%2Fother%2Fx.md", MainFrame, true, Cancel),
            ("/tmp/other/x.md", MainFrame, true, Cancel),
            ("/tmp/notes/notes.txt", MainFrame, true, Cancel),
            ("/tmp/notes", MainFrame, true, Cancel),
            ("/tmp/notes/sub/guide.md", Subframe, true, Cancel),
            ("/tmp/notes/sub/guide.md", NewWindow, true, Cancel),
        ] {
            let url = link_address(&page, path);
            assert_eq!(
                decide(&action(&url, target, user), &page),
                decision,
                "{url} {target:?} {user}"
            );
        }
    }

    /// A link page shown for another machine judges a link by that machine's paths, which need not exist here: a
    /// Windows origin's folder on any host, and a POSIX one's files missing from this machine.
    #[test]
    fn a_replica_link_page_judges_links_by_the_origins_paths() {
        for (root, inside, outside) in [
            ("/nowhere/notes", "/nowhere/notes/sub/guide.md", "/nowhere/other/x.md"),
            (r"C:\notes", r"C:\NOTES\sub\guide.md", r"C:\other\x.md"),
        ] {
            let grant = super::super::markdown_page::MarkdownLinkGrant {
                path: format!("{root}{}readme.md", if root.starts_with('/') { "/" } else { "\\" }),
                root: root.to_owned(),
            };
            let page = HtmlOverlay::linked(
                HtmlSource::Replica {
                    path: grant.path.clone(),
                    content: ReplicaContent::Markdown,
                },
                HtmlPageFlags {
                    navigation: true,
                    ..HtmlPageFlags::default()
                },
                Some(grant.clone()),
            );
            let decided = |path: &str, target| {
                let url = super::super::replica_file_url(page.id, path).unwrap();
                decide(&action(url.as_str(), target, true), &page)
            };
            assert_eq!(decided(&grant.path, MainFrame), Allow, "{root}");
            assert_eq!(decided(inside, MainFrame), Allow, "{inside}");
            assert_eq!(decided(inside, Subframe), Cancel, "{inside}");
            assert_eq!(decided(outside, MainFrame), Cancel, "{outside}");
            assert_eq!(decided(&inside.replace(".md", ".txt"), MainFrame), Cancel, "{inside}");
            let other = super::super::replica_file_url(uuid::Uuid::new_v4(), inside).unwrap();
            assert_eq!(decide(&action(other.as_str(), MainFrame, true), &page), Cancel);
        }
    }

    /// Upstream's `HtmlOverlayTests.aLinkPageRefusesAnotherPagesAddressAndAPageWithoutAGrant`.
    #[test]
    fn a_link_page_refuses_another_pages_address_and_a_page_without_a_grant() {
        let linked = link_page(Some(notes()));
        let plain = link_page(None);
        let other = link_page(Some(notes()));
        let readme = "/tmp/notes/readme.md";
        let decided = |url: &str, user: bool, page: &HtmlOverlay| decide(&action(url, MainFrame, user), page);
        assert_eq!(decided(&link_address(&other, readme), true, &linked), Cancel);
        assert_eq!(decided(&link_address(&plain, readme), true, &plain), Cancel);
        assert_eq!(decided("https://example.com/x.md", true, &linked), OpenExternal);
        assert_eq!(decided("https://example.com/x.md", false, &linked), Cancel);
        let file = Url::from_file_path(super::super::os_path(readme)).unwrap();
        assert_eq!(decided(file.as_str(), true, &linked), Cancel);
    }
}
