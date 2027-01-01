//! Native custom scheme addresses, kept distinct from network URLs.
use uuid::Uuid;
pub const GRANT_PROTOCOL: &str = super::super::policy::GRANT_SCHEME;
pub const TEXT_PROTOCOL: &str = ngterm_core::html::text_address::SCHEME;
pub const REPLICA_PROTOCOL: &str = ngterm_core::html::REPLICA_SCHEME;
pub fn text_address(page: Uuid) -> String {
    format!("{TEXT_PROTOCOL}://{page}/")
}
/// Whether `uri` is under the text protocol's name, whatever host and path follow it.
pub fn is_text_address(uri: &str) -> bool {
    uri.starts_with("ngterm-text:")
}
pub fn requests_text_document(uri: &str) -> bool {
    text_page(uri).is_some()
}
/// The page whose text `uri` is the address of, which a form to itself gives a query.
pub fn text_page(uri: &str) -> Option<Uuid> {
    let url = url::Url::parse(uri).ok()?;
    let document = url.scheme() == TEXT_PROTOCOL && url.path() == "/";
    url.host_str()
        .and_then(|host| Uuid::parse_str(host).ok())
        .filter(|_| document)
}
pub fn granted_address(path: &str) -> Option<String> {
    let file = url::Url::from_file_path(path).ok()?;
    Some(format!("{GRANT_PROTOCOL}://localhost{}", file.path()))
}
/// The address a replica page loads `path`, a file on the machine that opened it, from.
pub fn replica_address(page: Uuid, path: &str) -> Option<String> {
    ngterm_core::html::replica_file_url(page, path).map(|url| url.to_string())
}
/// The address a Markdown link page loads `path`, a file on this machine, from.
pub fn markdown_address(page: Uuid, path: &str) -> Option<String> {
    ngterm_core::html::markdown_link_url(page, path).map(|url| url.to_string())
}
/// The address an image page's picture or a PDF page's file loads from: its page-scheme address `url` as it is.
#[expect(
    clippy::unnecessary_wraps,
    reason = "the shared page code takes WebView2's fallible signature"
)]
pub fn staged_address(url: &url::Url) -> Option<String> {
    Some(url.to_string())
}
pub fn app_uri(engine: &str) -> String {
    if let Some(rest) = engine.strip_prefix("ngterm-file://localhost") {
        return format!("file://{rest}");
    }
    if requests_text_document(engine) {
        return url::Url::parse(engine)
            .ok()
            .map(|url| format!("about:blank{}", &url[url::Position::AfterPath..]))
            .unwrap_or_default();
    }
    engine.into()
}
pub fn request_app_uri(uri: &str) -> String {
    app_uri(uri)
}
#[cfg(test)]
pub fn is_network(uri: &str) -> bool {
    uri.starts_with("https:") || uri.starts_with("http:")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn file_addresses_round_trip_and_escape_reserved_characters() {
        let address = granted_address("/tmp/site/a #b.html").unwrap();
        assert_eq!(app_uri(&address), "file:///tmp/site/a%20%23b.html");
        assert!(!is_network(&address));
        assert!(!requests_text_document("ngterm-text://page/other"));
    }

    #[test]
    fn a_relative_path_has_no_granted_address() {
        assert_eq!(granted_address("site/a.html"), None);
        assert_eq!(
            granted_address("/tmp/a.html").as_deref(),
            Some("ngterm-file://localhost/tmp/a.html")
        );
    }

    #[test]
    fn a_text_page_is_its_document_and_everything_under_it_a_resource() {
        let document = text_address(Uuid::nil());
        assert_eq!(document, "ngterm-text://00000000-0000-0000-0000-000000000000/");
        assert!(requests_text_document(&document));
        assert!(requests_text_document(&format!("{document}#line-3")));
        assert_eq!(text_page(&document), Some(Uuid::nil()));
        let form = format!("{document}?page=2");
        assert_eq!(text_page(&form), Some(Uuid::nil()));
        let picture = format!("{document}logo.png");
        assert!(!requests_text_document(&picture) && is_text_address(&picture));
        assert_eq!(text_page("ngterm-text://example.com/?page=2"), None, "no page id");
    }

    #[test]
    fn other_addresses_are_no_text_page() {
        for uri in ["https://example.com/", "ngterm-file://localhost/", "not an address"] {
            assert!(!requests_text_document(uri), "{uri}");
            assert!(!is_text_address(uri), "{uri}");
        }
    }

    #[test]
    fn a_replica_address_is_rooted_at_the_page_and_escapes_its_path() {
        let page = "ngterm-page://00000000-0000-0000-0000-000000000000";
        assert_eq!(
            replica_address(Uuid::nil(), "/srv/a b%.html").unwrap(),
            format!("{page}/srv/a%20b%25.html")
        );
        assert_eq!(
            replica_address(Uuid::nil(), "a.html").unwrap(),
            format!("{page}/a.html")
        );
    }

    #[test]
    fn a_picture_loads_from_its_page_scheme_address_as_it_is() {
        let url = url::Url::parse("ngterm-page://00000000-0000-0000-0000-000000000000/image/3").unwrap();
        assert_eq!(staged_address(&url).as_deref(), Some(url.as_str()));
    }

    #[test]
    fn the_app_sees_a_text_document_as_a_blank_page_keeping_its_query_and_fragment() {
        let document = text_address(Uuid::nil());
        assert_eq!(app_uri(&document), "about:blank");
        assert_eq!(app_uri(&format!("{document}#line-3")), "about:blank#line-3");
        assert_eq!(app_uri(&format!("{document}?page=2#a")), "about:blank?page=2#a");
        assert_eq!(request_app_uri(&format!("{document}#line-3")), "about:blank#line-3");
    }

    #[test]
    fn the_app_sees_other_addresses_as_they_are() {
        for uri in [
            "https://example.com/a?b#c",
            "ngterm-text://page/logo.png",
            "about:blank",
        ] {
            assert_eq!(app_uri(uri), uri);
            assert_eq!(request_app_uri(uri), uri);
        }
    }
}
