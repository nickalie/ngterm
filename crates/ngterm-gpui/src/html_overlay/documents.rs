//! Trusted document rendering, isolated from authored page JavaScript (upstream's `MarkdownAssets`): the renderers
//! Markdown and text pages run in the backend's named world (a `WKContentWorld`, a WPE script world, a CDP isolated
//! world on `WebView2`), with the page's own JavaScript off, and the stylesheets they wear. Every viewer page (a
//! picture too) runs `page-escape.js` in that world, which reports an Esc the page left unhandled. A clicked HTML file
//! runs no renderer: its own markup is the page, behind its policy (`document_page`).

pub(super) use ngterm_core::html::renderer::{
    Built, FileStage, OriginRead, PICTURE_SEGMENT, STYLE, StagedFile, WORLD, build_replica_link, escape_report,
    pdf_file, renderer, serves_staged, text_style,
};
#[cfg(any(target_os = "linux", windows))]
use ngterm_core::html::text_bridge::HANDLER;
use ngterm_core::html::{HtmlSource, ReplicaContent, document_page, errors, markdown_page, pdf_page};

/// Why a page `source` shows refuses the browser hand-off: the app built its document, so a browser would get the raw
/// file instead, or the saved page could not be read and names nothing to hand over.
pub(super) fn browser_refusal(source: &HtmlSource) -> Option<&'static str> {
    match source {
        HtmlSource::Markdown { .. } => Some(errors::MARKDOWN_IN_OVERLAY),
        HtmlSource::Text { .. } => Some(errors::TEXT_IN_OVERLAY),
        HtmlSource::Document { .. } => Some(errors::DOCUMENT_IN_OVERLAY),
        HtmlSource::Pdf { .. } => Some(errors::PDF_IN_OVERLAY),
        HtmlSource::Unreadable { .. } => Some(errors::UNREADABLE_PAGE),
        _ => None,
    }
}

/// The page a clicked HTML file's bytes make for this platform's engine: `WebView2`'s Chromium reaches link hints past
/// the CSP and its request filter, so its page also makes every `<link>` inert and turns DNS prefetch off
/// ([`document_page::chromium_page`]); `WebKit` checks them against the page's content filter.
fn document_page_builder() -> fn(Vec<u8>) -> Option<String> {
    if cfg!(windows) {
        document_page::chromium_page
    } else {
        document_page::page
    }
}

/// ngterm's settings of the PDF viewer `WebKit` shows a PDF page in, its margins `dark` or light: run in the viewer's own
/// world before it starts.
#[cfg(target_os = "linux")]
pub(super) fn pdf_viewer_script(dark: bool) -> String {
    include_str!("../../../../resources/html/pdf-viewer.js")
        .replace("NGTERM_VIEWER_THEME", if dark { "2" } else { "1" })
}

/// [`renderer`] for a PDF page, which also reports a file the viewer cannot read ([`unreadable_report`]): `pdf-viewer.js`
/// tells it with an event, since the handler is in the renderer's world alone.
#[cfg(target_os = "linux")]
pub(super) fn pdf_renderer(source: &HtmlSource) -> Option<String> {
    let handler = HANDLER;
    renderer(source).map(|renderer| {
        format!(
            "{renderer};\nwindow.addEventListener('ngterm-pdf-unreadable', () => \
             window.webkit.messageHandlers.{handler}.postMessage({{ unreadable: true }}));"
        )
    })
}

/// Whether a report on the text page's handler is [`pdf_renderer`]'s: the viewer could not read the page's file.
#[cfg(target_os = "linux")]
pub(super) fn unreadable_report(body: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(body).is_ok_and(|report| report["unreadable"] == true)
}

/// What `page-escape.js` reports, for a PDF page, whose viewer runs no script of ngterm's.
#[cfg(windows)]
pub(super) const ESCAPE_REPORT: &str = r#"{"escape":true}"#;

/// The CDP binding a viewer page's renderer reports through on `WebView2`, which has no message handler in a named
/// world.
#[cfg(windows)]
pub(super) const RENDERER_BINDING: &str = "ngtermTextPageBinding";

/// The renderer's `window.webkit.messageHandlers.ngtermTextPage` on `WebView2`: a shim in its world over
/// [`RENDERER_BINDING`], which carries the report as JSON.
#[cfg(windows)]
fn renderer_channel() -> String {
    let handler = HANDLER;
    format!(
        "window.webkit = {{ messageHandlers: {{ {handler}: {{ postMessage: (body) => \
         {RENDERER_BINDING}(JSON.stringify(body)) }} }} }};"
    )
}

/// `WebView2` installs at document creation and `WKWebView` at document end; the isolated script renders when the DOM
/// is ready, waiting for `DOMContentLoaded` when needed so the inert data elements exist. On `WebView2` a viewer page's
/// renderer (a picture, Markdown or text) reports through `renderer_channel`'s shim. `None` for a page with no renderer.
#[cfg(any(target_os = "macos", windows))]
pub(super) fn document_start_script(source: &HtmlSource) -> Option<String> {
    #[cfg(windows)]
    let channel = if source.kind().is_viewer() {
        renderer_channel()
    } else {
        String::new()
    };
    #[cfg(not(windows))]
    let channel = "";
    renderer(source).map(|renderer| {
        format!(
            "(() => {{ {channel} const render = () => {{\n{renderer}\n}}; if(document.readyState === 'loading') document.addEventListener('DOMContentLoaded',render,{{once:true}}); else render(); }})();"
        )
    })
}

/// Reads an image, Markdown, clicked HTML or PDF page's document on a worker, never through the web engine's file or
/// network permissions; an image page's picture and a PDF file come back as their checked bytes.
pub(super) fn read_page(source: &HtmlSource) -> Result<Built, String> {
    match source {
        HtmlSource::Image { path } => {
            let image = ngterm_core::html::documents::probe_image(std::path::Path::new(path))?;
            Ok(Built::Picture(StagedFile {
                mime_type: image.mime_type,
                bytes: image.bytes,
            }))
        }
        HtmlSource::Markdown { path } => {
            let document = ngterm_core::html::documents::probe_markdown(std::path::Path::new(path))?;
            Ok(Built::Html(markdown_page::html(
                &document.markdown,
                &document.images,
                STYLE,
                false,
            )))
        }
        HtmlSource::Document { path } => {
            ngterm_core::html::documents::load_document(std::path::Path::new(path), document_page_builder())
                .map(Built::Html)
        }
        HtmlSource::Pdf { path } => pdf_page::read(std::path::Path::new(path)).map(pdf_file),
        // a text page's documents are its bridge's (`text_page`), which carry the model's search
        _ => unreachable!("only image, markdown, document and pdf sources are read through bounded probes"),
    }
}

/// [`ngterm_core::html::renderer::build_replica_page`] with this platform's engine's documents.
pub(super) fn build_replica_page(
    path: &str,
    content: ReplicaContent,
    read: &mut OriginRead<'_>,
) -> Result<Built, String> {
    ngterm_core::html::renderer::build_replica_page(path, content, document_page_builder(), read)
}

/// Whether `source` is an HTML file shown from its text ([`html_text`]): its own markup can load the page again (a
/// script, a refresh, a form), so the app answers each load of its text address with the file as it is then.
pub(super) fn shows_html_text(source: &HtmlSource) -> bool {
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

/// The text of the HTML file that `source` shows without a grant, as the file is now; `read` brings a file of the
/// machine that opened the page. Blocking: a worker's.
pub(super) fn html_text(source: &HtmlSource, read: &mut OriginRead<'_>) -> Result<String, String> {
    let built = match source {
        HtmlSource::File { path, grant_root: None } => {
            return std::fs::read_to_string(path).map_err(|error| error.to_string());
        }
        HtmlSource::Document { .. } => read_page(source)?,
        HtmlSource::Replica {
            path,
            content: content @ ReplicaContent::Document,
        } => build_replica_page(path, *content, read)?,
        _ => return Err(super::policy::NOT_THIS_PAGE.to_owned()),
    };
    match built {
        Built::Html(html) => Ok(html),
        Built::Picture(_) | Built::Pdf(_) => Err(super::policy::NOT_THIS_PAGE.to_owned()),
    }
}

/// Why a link page's source refuses a read: the file is not Markdown inside the page's folder once its symlinks are
/// resolved.
pub(super) const NOT_A_LINKED_FILE: &str = "not a markdown file in the page's folder";

/// The document a link page shows for `requested`, a file its page scheme was asked for (upstream's
/// `MarkdownPageSource.linkSource`): judged again by the grant's rules when it is read, the page's own file included,
/// read at the normalized request, and built with its links kept. Blocking: a worker's.
pub(super) fn read_linked(requested: &str, grant: &markdown_page::MarkdownLinkGrant) -> Result<String, String> {
    let file = markdown_page::linked_document(requested, grant).ok_or_else(|| NOT_A_LINKED_FILE.to_owned())?;
    let document = ngterm_core::html::documents::probe_markdown(std::path::Path::new(&file))?;
    Ok(markdown_page::html(&document.markdown, &document.images, STYLE, true))
}

/// A completion from an older load or from a released page must never reach its engine.
#[derive(Debug, Default)]
pub(super) struct Generation(std::cell::Cell<u64>);

impl Generation {
    pub(super) fn next(&self) -> u64 {
        let next = self.0.get().wrapping_add(1);
        self.0.set(next);
        next
    }

    pub(super) fn current(&self, generation: u64) -> bool {
        self.0.get() == generation
    }

    /// Whether `title` is only the address of a load of PDF page `page`, or the number at its end, which Edge's viewer
    /// gives to a file with no title. The title and the address come in any order, thus an earlier load counts too.
    #[cfg(any(test, target_os = "macos", windows))]
    pub(super) fn names_pdf_load(&self, page: uuid::Uuid, title: &str) -> bool {
        // each engine spells the scheme and the host its own way, but the host ends in the page's id
        let folder = format!("{}/{}/", page.hyphenated(), pdf_page::SEGMENT);
        let title = title.to_ascii_lowercase();
        let load = title.rsplit_once(&folder).map_or(title.as_str(), |(_, load)| load);
        load.parse()
            .is_ok_and(|number: u64| number.to_string() == load && (1..=self.0.get()).contains(&number))
    }
}

#[cfg(test)]
mod tests {
    use ngterm_core::remote::replica_page::ContentFailures;

    use super::*;

    fn document(built: Built) -> String {
        let Built::Html(html) = built else {
            panic!("a picture, not a document")
        };
        html
    }

    fn png(width: u32) -> Vec<u8> {
        use image::ImageEncoder as _;
        let mut bytes = Vec::new();
        image::codecs::png::PngEncoder::new(&mut bytes)
            .write_image(
                &vec![7; (width * 4) as usize],
                width,
                1,
                image::ExtendedColorType::Rgba8,
            )
            .unwrap();
        bytes
    }

    /// Reads from `files` (path to bytes) as an origin's channel would, recording each path and cap asked.
    fn origin(
        files: Vec<(String, Vec<u8>)>,
        asked: &mut Vec<(String, usize)>,
    ) -> impl FnMut(&str, usize, ContentFailures) -> Result<Vec<u8>, String> + '_ {
        move |path: &str, limit: usize, failures: ContentFailures| {
            asked.push((path.to_owned(), limit));
            files
                .iter()
                .find(|(file, _)| file == path)
                .map(|(_, bytes)| bytes.clone())
                .ok_or(failures.unreadable)
        }
    }

    fn os(path: &str) -> String {
        if cfg!(windows) {
            format!("C:{}", path.replace('/', "\\"))
        } else {
            path.to_owned()
        }
    }

    #[test]
    fn a_text_source_refuses_the_browser_hand_off() {
        let source = HtmlSource::Text {
            path: "/tmp/main.go".to_owned(),
            line: Some(2),
        };
        assert_eq!(browser_refusal(&source), Some(errors::TEXT_IN_OVERLAY));
        let unreadable = HtmlSource::Unreadable {
            reason: "unreadable".to_owned(),
        };
        assert_eq!(browser_refusal(&unreadable), Some(errors::UNREADABLE_PAGE));
    }

    #[test]
    fn a_title_names_a_pdf_load_by_its_address_alone() {
        let loads = Generation::default();
        let page = uuid::Uuid::new_v4();
        assert!(!loads.names_pdf_load(page, "1"), "no load yet");
        loads.next();
        loads.next();
        let host = format!("ngterm-page.{page}");
        for address in [
            "1",
            "2",
            &format!("{host}/pdf/1"),
            &format!("https://{host}/pdf/2"),
            &format!("{}/pdf/2", host.to_uppercase()),
        ] {
            assert!(loads.names_pdf_load(page, address), "{address}");
        }
        for title in [
            "",
            "A paper",
            "0",
            "3",
            "02",
            "+2",
            "2 papers",
            "notes/2",
            "Notes/pdf/2",
            "https://example.com/pdf/1",
            &format!("{host}/pdf/3"),
            &format!("ngterm-page.{}/pdf/1", uuid::Uuid::new_v4()),
        ] {
            assert!(!loads.names_pdf_load(page, title), "{title}");
        }
    }

    /// A picture read for a page is its checked bytes, which its page serves through the page scheme.
    #[test]
    fn an_image_source_reads_its_picture_as_checked_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.png");
        std::fs::write(&path, png(2)).unwrap();
        let source = HtmlSource::Image {
            path: path.to_string_lossy().into_owned(),
        };
        let Ok(Built::Picture(checked)) = read_page(&source) else {
            panic!("not a picture")
        };
        assert_eq!((checked.mime_type.as_str(), checked.bytes), ("image/png", png(2)));
        std::fs::write(&path, b"not a picture").unwrap();
        assert_eq!(
            read_page(&source).unwrap_err(),
            format!("not a png, jpg, gif or webp image: {}", path.display())
        );
    }

    /// A PDF file is checked bytes for its page alone, read here or on the machine that opened the page; nothing hands it
    /// to a browser.
    #[test]
    fn a_pdf_source_reads_its_file_as_checked_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.pdf");
        std::fs::write(&path, "%PDF-1.7").unwrap();
        let source = HtmlSource::Pdf {
            path: path.to_string_lossy().into_owned(),
        };
        let file = Built::Pdf(StagedFile {
            mime_type: "application/pdf".to_owned(),
            bytes: b"%PDF-1.7".to_vec(),
        });
        assert_eq!(read_page(&source), Ok(file.clone()));
        assert_eq!(browser_refusal(&source), Some(errors::PDF_IN_OVERLAY));
        assert!(serves_staged(&source));
        std::fs::write(&path, "text").unwrap();
        assert_eq!(
            read_page(&source).unwrap_err(),
            format!("not a pdf file: {}", path.display())
        );

        let there = os("/o/a.pdf");
        let build = |bytes: &[u8]| {
            let mut asked = Vec::new();
            let mut read = origin(vec![(there.clone(), bytes.to_vec())], &mut asked);
            let built = build_replica_page(&there, ReplicaContent::Pdf, &mut read);
            drop(read);
            assert_eq!(asked, [(there.clone(), pdf_page::MAX_BYTES)]);
            built
        };
        assert_eq!(build(b"%PDF-1.7"), Ok(file));
        assert_eq!(build(b"text").unwrap_err(), format!("not a pdf file: {there}"));
    }

    /// A clicked HTML file reads on the worker into its own markup behind the policy, with no renderer; an unreadable
    /// one fails with upstream's probe message, and the browser hand-off is refused.
    #[test]
    fn a_document_source_reads_into_its_own_page_behind_the_policy() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pr.html");
        std::fs::write(
            &path,
            "<!doctype html><title>pr</title><link rel=preconnect href=http://h>",
        )
        .unwrap();
        let source = HtmlSource::Document {
            path: path.to_string_lossy().into_owned(),
        };
        let html = read_page(&source).map(document).unwrap();
        assert!(
            html.starts_with(&format!("<!doctype html>{}", document_page::POLICY)),
            "{html}"
        );
        assert_eq!(html.contains("<ngterm-inert-link"), cfg!(windows), "{html}");
        assert_eq!(renderer(&source), None);
        assert_eq!(browser_refusal(&source), Some(errors::DOCUMENT_IN_OVERLAY));
        let missing = HtmlSource::Document {
            path: dir.path().join("missing.html").to_string_lossy().into_owned(),
        };
        assert_eq!(
            read_page(&missing).unwrap_err(),
            format!("unreadable html file: {}", dir.path().join("missing.html").display())
        );
    }

    /// Upstream's `MarkdownPageRenderingTests` link-source cases at the reader: a linked file inside the grant is built
    /// with its links kept and its own pictures, the page's own file is judged as any other, and a file outside the
    /// grant or not Markdown is refused without being read.
    #[test]
    fn a_link_pages_source_reads_only_markdown_inside_its_grant() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir(root.join("sub")).unwrap();
        std::fs::write(root.join("README.md"), "[guide](sub/guide.md)").unwrap();
        std::fs::write(root.join("sub/guide.md"), "# Guide\n\n![shot](shot.png)").unwrap();
        std::fs::write(root.join("sub/shot.png"), png(2)).unwrap();
        std::fs::write(root.join("notes.txt"), "x").unwrap();
        let readme = root.join("README.md").to_string_lossy().into_owned();
        let grant = markdown_page::link_grant(&readme, "/nowhere").unwrap();
        let at = |name: &str| {
            std::path::Path::new(&grant.root)
                .join(name)
                .to_string_lossy()
                .into_owned()
        };

        let first = read_linked(&grant.path, &grant).unwrap();
        assert!(first.contains("data-links=\"local\"") && first.contains("[guide](sub/guide.md)"));
        let guide = read_linked(&at("sub/guide.md"), &grant).unwrap();
        assert!(
            guide.contains("# Guide") && guide.contains("data:image/png;base64,"),
            "{guide}"
        );
        for refused in [at("notes.txt"), at("../outside.md"), "/etc/x.md".to_owned()] {
            assert_eq!(
                read_linked(&refused, &grant),
                Err(NOT_A_LINKED_FILE.to_owned()),
                "{refused}"
            );
        }
        assert!(read_linked(&at("sub/missing.md"), &grant).is_err());
        let plain = HtmlSource::Markdown { path: readme };
        assert!(!read_page(&plain).map(document).unwrap().contains("data-links"));
    }
}
