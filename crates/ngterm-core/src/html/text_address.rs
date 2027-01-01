//! The address of an HTML file that its page shows from its text: one that the app answers with the file as it is then,
//! so that the page can load itself again (a script, a refresh, a link, a form). The policy judges that address as the
//! `about:blank` upstream shows the text at. WPE gives the page there no origin, and a phone does the same with a policy.
//! `WKWebView` on macOS and `WebView2` have no such rule: there, only the address keeps the page from the others.

use url::{Position, Url};
use uuid::Uuid;

use super::renderer::{Built, DocumentBuilder, OriginRead, build_replica_page};
use super::viewer::NOT_THIS_PAGE;
use super::{HtmlOverlay, HtmlSource, ReplicaContent, documents};

/// The address scheme of the texts.
pub const SCHEME: &str = "ngterm-text";

/// The address page `page` loads its HTML file's text from.
#[must_use]
pub fn text_uri(page: Uuid) -> String {
    format!("{SCHEME}://{page}/")
}

/// `uri` when it names the document of page `page`'s text address, which a form to itself gives a query.
#[must_use]
pub fn text_document(uri: &str, page: Uuid) -> Option<Url> {
    let url = Url::parse(uri).ok()?;
    let own = url.host_str() == Some(page.to_string().as_str());
    (own && url.scheme() == SCHEME && url.path() == "/").then_some(url)
}

/// Whether `source` is an HTML file shown from its text ([`html_text`]).
#[must_use]
pub fn shows_html_text(source: &HtmlSource) -> bool {
    matches!(
        source,
        HtmlSource::File { grant_root: None, .. }
            | HtmlSource::Document { .. }
            | HtmlSource::Replica {
                content: ReplicaContent::Document,
                ..
            }
    )
}

/// `uri` as the policy judges it when it is the text address of `overlay`'s own page: `about:blank`, its query and its
/// fragment kept. `None` for any other text address too, which the policy refuses as it is.
#[must_use]
pub fn blank_uri(uri: &str, overlay: &HtmlOverlay) -> Option<String> {
    let url = text_document(uri, overlay.id).filter(|_| shows_html_text(&overlay.source))?;
    Some(format!("about:blank{}", &url[Position::AfterPath..]))
}

/// The text of the HTML file that `source` shows without a grant, as the file is now: `document` makes a clicked file's
/// page for the engine, and `read` brings a file of the machine that opened the page. Blocking: a worker's.
///
/// # Errors
///
/// Why the file cannot be read, or that the page shows no such text.
pub fn html_text(source: &HtmlSource, document: DocumentBuilder, read: &mut OriginRead<'_>) -> Result<String, String> {
    match source {
        HtmlSource::File { path, grant_root: None } => std::fs::read_to_string(path).map_err(|error| error.to_string()),
        HtmlSource::Document { path } => documents::load_document(std::path::Path::new(path), document),
        HtmlSource::Replica {
            path,
            content: content @ ReplicaContent::Document,
        } => match build_replica_page(path, *content, document, read)? {
            Built::Html(html) => Ok(html),
            Built::Picture(_) | Built::Pdf(_) => Err(NOT_THIS_PAGE.to_owned()),
        },
        _ => Err(NOT_THIS_PAGE.to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::super::document_page::{self, POLICY};
    use super::super::{HtmlNavigationAction, HtmlNavigationDecision, HtmlNavigationTarget};
    use super::super::{HtmlPageFlags, decide};
    use super::*;

    fn page(source: HtmlSource) -> HtmlOverlay {
        HtmlOverlay::new(source, HtmlPageFlags::default())
    }

    fn replica(content: ReplicaContent) -> HtmlSource {
        HtmlSource::Replica {
            path: "/srv/a.html".to_owned(),
            content,
        }
    }

    fn file(grant_root: Option<&str>) -> HtmlSource {
        HtmlSource::File {
            path: "/srv/a.html".to_owned(),
            grant_root: grant_root.map(str::to_owned),
        }
    }

    fn document() -> HtmlSource {
        HtmlSource::Document {
            path: "/srv/a.html".to_owned(),
        }
    }

    #[test]
    fn a_text_page_loads_itself_with_a_query_and_a_fragment() {
        for source in [file(None), document(), replica(ReplicaContent::Document)] {
            let page = page(source);
            let own = text_uri(page.id);
            for rest in ["", "?page=2", "#a", "?page=2#a"] {
                let blank = blank_uri(&format!("{own}{rest}"), &page).expect("the page's own text");
                assert_eq!(blank, format!("about:blank{rest}"));
                let action = HtmlNavigationAction {
                    url: Url::parse(&blank).unwrap(),
                    target: HtmlNavigationTarget::MainFrame,
                    user_activated: false,
                };
                assert_eq!(
                    decide(&action, &page),
                    HtmlNavigationDecision::Allow,
                    "{:?}",
                    page.source
                );
            }
        }
    }

    #[test]
    fn no_other_text_address_reads_as_the_page() {
        let text = page(replica(ReplicaContent::Document));
        let own = text_uri(text.id);
        for uri in [
            text_uri(Uuid::new_v4()),
            format!("{own}logo.png"),
            own.replace(SCHEME, "ngterm-page"),
            "https://example.com/".to_owned(),
            "no address".to_owned(),
        ] {
            assert_eq!(blank_uri(&uri, &text), None, "{uri}");
        }
        for source in [
            file(Some("/srv")),
            HtmlSource::Url(Url::parse("https://example.com/").unwrap()),
            replica(ReplicaContent::Html),
            replica(ReplicaContent::Markdown),
            replica(ReplicaContent::Text { line: None }),
        ] {
            let page = page(source);
            assert_eq!(blank_uri(&text_uri(page.id), &page), None, "{:?}", page.source);
        }
    }

    #[test]
    fn each_read_of_a_text_gets_the_file_as_it_is() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("a.html");
        let name = path.to_str().unwrap().to_owned();
        let local = HtmlSource::File {
            path: name.clone(),
            grant_root: None,
        };
        let clicked = HtmlSource::Document { path: name };
        let of_here = |source: &HtmlSource| {
            html_text(source, document_page::page, &mut |_, _, _| {
                panic!("no file of another machine")
            })
        };
        for text in ["<p>one", "<p>two"] {
            std::fs::write(&path, text).unwrap();
            assert_eq!(of_here(&local).unwrap(), text);
            assert_eq!(of_here(&clicked).unwrap(), format!("{POLICY}{text}"));
            let mut read = |path: &str, _: usize, _| {
                assert_eq!(path, "/srv/a.html");
                Ok(text.as_bytes().to_vec())
            };
            let shown = html_text(&replica(ReplicaContent::Document), document_page::page, &mut read);
            assert_eq!(shown.unwrap(), format!("{POLICY}{text}"));
        }
        std::fs::remove_file(&path).unwrap();
        assert!(of_here(&local).is_err() && of_here(&clicked).is_err());
        let gone = html_text(
            &replica(ReplicaContent::Document),
            document_page::page,
            &mut |_, _, _| Err("no such file".to_owned()),
        );
        assert_eq!(gone, Err("no such file".to_owned()));
        for other in [
            file(Some("/srv")),
            replica(ReplicaContent::Markdown),
            replica(ReplicaContent::Pdf),
        ] {
            assert_eq!(of_here(&other), Err(NOT_THIS_PAGE.to_owned()), "{other:?}");
        }
    }
}
