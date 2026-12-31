//! Trusted document rendering, isolated from authored page JavaScript (upstream's `MarkdownAssets`): the renderers
//! Markdown and text pages run in the backend's named world (a `WKContentWorld`, a WPE script world, a CDP isolated
//! world on `WebView2`), with the page's own JavaScript off, and the stylesheets they wear. Every viewer page (a
//! picture too) runs `page-escape.js` in that world, which reports an Esc the page left unhandled. A clicked HTML file
//! runs no renderer: its own markup is the page, behind its policy (`document_page`).

use ngterm_core::html::{HtmlPageKind, HtmlSource, ReplicaContent, document_page, errors, markdown_page, pdf_page};
use ngterm_core::remote::replica_page::ContentFailures;

pub(super) const WORLD: &str = "ngterm-markdown";
pub(super) const STYLE: &str = include_str!("../../../../resources/markdown/page.css");
const MARKDOWN: &str = include_str!("../../../../resources/markdown/markdown-it-14.1.0.min.js");
const HIGHLIGHT: &str = include_str!("../../../../resources/markdown/highlight-11.11.1.min.js");
const RENDER: &str = include_str!("../../../../resources/markdown/render.js");
const TEXT: &str = include_str!("../../../../resources/markdown/text.js");
const TEXT_STYLE: &str = include_str!("../../../../resources/markdown/text.css");
/// ngterm's narrow-page rules over `text.css` (a fix over upstream, kept out of the vendored copy).
const TEXT_NARROW_STYLE: &str = include_str!("../../../../resources/html/text-narrow.css");
/// ngterm's repaint of the text block after a search highlight changes (a fix over upstream, kept out of the vendored
/// copy).
const TEXT_REPAINT: &str = include_str!("../../../../resources/html/text-repaint.js");
/// ngterm's split of the text into short text nodes, which keeps a search with thousands of matches fast (a fix over
/// upstream, kept out of the vendored copy).
const TEXT_SPLIT: &str = include_str!("../../../../resources/html/text-split.js");
/// ngterm's report of a diff page's file list holding the keyboard (an addition over upstream, kept out of the vendored
/// copy).
const TEXT_FILE_LIST: &str = include_str!("../../../../resources/html/text-file-list.js");
/// ngterm's guard of an open find box or file list against a press from before it opened (a fix over upstream, kept out
/// of the vendored copy).
const TEXT_LATE_PRESS: &str = include_str!("../../../../resources/html/text-late-press.js");
const TEXT_CARET: &str = include_str!("../../../../resources/html/text-caret.js");
/// ngterm's report of an Esc a viewer page left unhandled, which closes the page, and its drop of a held Esc's repeats
/// (upstream's `HtmlOverlayWebView.cancelOperation`, #1110).
const ESCAPE: &str = include_str!("../../../../resources/html/page-escape.js");

/// The Markdown renderer: markdown-it, highlight.js and `render.js`.
pub(super) fn script() -> String {
    [MARKDOWN, HIGHLIGHT, RENDER].join(";\n")
}

/// The text page renderer (upstream's `textScript`): highlight.js and `text.js`, with no Markdown parser. Until the
/// page has a host channel, `text.js`'s posts to the host fail inside its own `try`, and are dropped.
///
/// A log document carries its build generation (`data-load`), which `text.js` does not report: the wrapper reads it
/// before `text.js` takes the source element away, and once `text.js` ran and posted its own `{ready}`, posts `{ready,
/// load}`, the report a log page's follower takes, so an older document's late report cannot release a newer build (a
/// fix over upstream).
///
/// ngterm's `text-split.js` runs before `text.js`: it splits each text of the code element into text nodes of at most
/// 64 lines, since `WebKit` checks each search highlight on each line of a painted text node (a fix over upstream).
/// ngterm's `text-repaint.js` runs before `text.js` too: `WebKit` leaves a strip of an earlier search match in the line
/// gap when the text is in many text nodes, and the script repaints the text block after each highlight change (a fix
/// over upstream). ngterm's `text-file-list.js` posts `{fileList}` when a diff page's file list gets the keyboard or
/// loses it, so the app keymap leaves Ctrl-N and Ctrl-P to the list (`keymap_dispatch`). ngterm's `text-late-press.js`
/// runs after `text.js`, whose `ngtermTextFocusSearch` it wraps: it keeps the keyboard in the find box or the file list
/// when a press from before it opened comes late (a fix over upstream). ngterm's `text-caret.js` runs after `text.js`
/// too, and before the ready report: a rebuilt page's search field takes the keyboard back while the page loads, so no key
/// after the load goes past it (a fix over upstream).
pub(super) fn text_script() -> String {
    let handler = super::text_page::HANDLER;
    format!(
        "{HIGHLIGHT};\n{TEXT_SPLIT};\n{TEXT_REPAINT};\n{TEXT_FILE_LIST};\n\
         (() => {{ const load = Number(document.getElementById('ngterm-text')?.dataset.load);\n{TEXT};\n\
         {TEXT_LATE_PRESS};\n{TEXT_CARET};\n\
         if (Number.isSafeInteger(load)) {{ try {{ window.webkit.messageHandlers.{handler}.postMessage({{ ready: true, \
         load }}); }} catch (_) {{}} }} }})();"
    )
}

/// The text page's stylesheet (upstream's `textStyle`): the Markdown stylesheet, for the theme colors and highlight
/// rules both pages share, with `text.css` over it, and ngterm's `text-narrow.css` last: under 400px it makes the bar's
/// gaps smaller, so a log page in a narrow pane keeps all its search buttons (a fix over upstream).
pub(super) fn text_style() -> String {
    format!("{STYLE}\n{TEXT_STYLE}\n{TEXT_NARROW_STYLE}")
}

/// The renderer `source` runs, at document end, in the backend's named helper world; `None` for a page with none. A
/// replica runs its kind's, which a page built here needs as a local one does (upstream's `installScripts` by kind).
/// Every viewer page (a picture, Markdown, text or PDF) also runs `page-escape.js`, which reports through the text page's
/// handler ([`escape_report`]).
pub(super) fn renderer(source: &HtmlSource) -> Option<String> {
    let renderer = match source.kind() {
        HtmlPageKind::Markdown => script(),
        HtmlPageKind::Text => text_script(),
        HtmlPageKind::Image | HtmlPageKind::Pdf => String::new(),
        _ => return None,
    };
    Some(format!("{renderer};\n{ESCAPE}"))
}

/// Whether a report on the text page's handler is `page-escape.js`'s: an Esc the viewer page left unhandled.
pub(super) fn escape_report(body: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(body).is_ok_and(|report| report["escape"] == true)
}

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
    let handler = super::text_page::HANDLER;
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
    let handler = super::text_page::HANDLER;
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

/// What a page read on a worker shows: its document, or a picture or PDF file its page serves through the page scheme.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Built {
    Html(String),
    Picture(StagedFile),
    /// Loaded as the page itself, which the engine shows in its PDF viewer.
    Pdf(StagedFile),
}

/// A checked file: its bytes and the type its signature names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct StagedFile {
    pub mime_type: String,
    pub bytes: Vec<u8>,
}

/// Reads an image, Markdown, clicked HTML or PDF page's document on a worker, never through the web engine's file or
/// network permissions; an image page's picture and a PDF file come back as their checked bytes.
pub(super) fn read_page(source: &HtmlSource) -> Result<Built, String> {
    match source {
        HtmlSource::Image { path } => {
            let image = ngterm_app::documents::probe_image(std::path::Path::new(path))?;
            Ok(Built::Picture(StagedFile {
                mime_type: image.mime_type,
                bytes: image.bytes,
            }))
        }
        HtmlSource::Markdown { path } => {
            let document = ngterm_app::documents::probe_markdown(std::path::Path::new(path))?;
            Ok(Built::Html(markdown_page::html(
                &document.markdown,
                &document.images,
                STYLE,
                false,
            )))
        }
        HtmlSource::Document { path } => {
            ngterm_app::documents::load_document(std::path::Path::new(path), document_page_builder()).map(Built::Html)
        }
        HtmlSource::Pdf { path } => pdf_page::read(std::path::Path::new(path)).map(pdf_file),
        // a text page's documents are its bridge's (`text_page`), which carry the model's search
        _ => unreachable!("only image, markdown, document and pdf sources are read through bounded probes"),
    }
}

/// Whether `source` is an HTML file shown from its text ([`html_text`]): its own markup can load the page again (a
/// script, a refresh, a form), so the app answers each load of its text address with the file as it is then.
#[cfg(any(target_os = "macos", windows))]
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

fn pdf_file(bytes: Vec<u8>) -> Built {
    Built::Pdf(StagedFile {
        mime_type: pdf_page::MIME.to_owned(),
        bytes,
    })
}

/// Why a link page's source refuses a read: the file is not Markdown inside the page's folder once its symlinks are
/// resolved.
pub(super) const NOT_A_LINKED_FILE: &str = "not a markdown file in the page's folder";

/// The document a link page shows for `requested`, a file its page scheme was asked for (upstream's
/// `MarkdownPageSource.linkSource`): judged again by the grant's rules when it is read, the page's own file included,
/// read at the normalized request, and built with its links kept. Blocking: a worker's.
pub(super) fn read_linked(requested: &str, grant: &markdown_page::MarkdownLinkGrant) -> Result<String, String> {
    let file = markdown_page::linked_document(requested, grant).ok_or_else(|| NOT_A_LINKED_FILE.to_owned())?;
    let document = ngterm_app::documents::probe_markdown(std::path::Path::new(&file))?;
    Ok(markdown_page::html(&document.markdown, &document.images, STYLE, true))
}

/// A blocking read of a file of the machine that opened a page: its path there, the cap and the failures' wording.
pub(super) type OriginRead<'a> = dyn FnMut(&str, usize, ContentFailures) -> Result<Vec<u8>, String> + 'a;

/// Builds the document of a page another machine opened from the bytes `read` brings from that machine (upstream's
/// `replicaContentPage`), on a worker: `read` takes the file's path there, the cap its read is under and how its failures
/// are worded, and blocks until the origin answered. The bytes are judged again here as a local file's would be, since
/// a file can change between the origin's check and this read; a Markdown page's pictures are read the same way under
/// the page's shared budget. An HTML page loads through its scheme and a text page through its bridge (`text_page`),
/// so neither is built here. An image replica's picture and a PDF file come back as their checked bytes, which the page
/// serves through the page scheme.
pub(super) fn build_replica_page(
    path: &str,
    content: ReplicaContent,
    read: &mut OriginRead<'_>,
) -> Result<Built, String> {
    let readable = !matches!(content, ReplicaContent::Text { .. });
    let Some((limit, failures)) = ngterm_app::documents::replica_read(content, path).filter(|_| readable) else {
        return Err(errors::REMOTE_FILE.to_owned());
    };
    let bytes = read(path, limit, failures)?;
    match content {
        ReplicaContent::Html | ReplicaContent::Text { .. } => {
            unreachable!("an HTML or text replica is refused before its read")
        }
        // the origin judged the file already, but its channel checks no pixel count
        ReplicaContent::Image { .. } => {
            let image = ngterm_app::documents::image_from_bytes(bytes, path)?;
            Ok(Built::Picture(StagedFile {
                mime_type: image.mime_type,
                bytes: image.bytes,
            }))
        }
        ReplicaContent::Markdown => replica_markdown(bytes, path, read, false).map(Built::Html),
        ReplicaContent::Document => {
            ngterm_app::documents::document_from_bytes(bytes, path, document_page_builder()).map(Built::Html)
        }
        ReplicaContent::Pdf => pdf_page::checked(bytes, &path).map(pdf_file),
    }
}

/// The document a Markdown link page shown here for another machine shows for `requested`, a file there its page scheme
/// was asked for (upstream's `MarkdownPageSource.replicaLinkSource`): read through `read`, where that machine judges it
/// against the grant it froze, under the Markdown cap, and built here with its links kept and its pictures read there.
/// Blocking: a worker's.
pub(super) fn build_replica_link(requested: &str, read: &mut OriginRead<'_>) -> Result<String, String> {
    let Some((limit, failures)) = ngterm_app::documents::replica_read(ReplicaContent::Markdown, requested) else {
        return Err(errors::REMOTE_FILE.to_owned());
    };
    let bytes = read(requested, limit, failures)?;
    replica_markdown(bytes, requested, read, true)
}

fn replica_markdown(bytes: Vec<u8>, path: &str, read: &mut OriginRead<'_>, links: bool) -> Result<String, String> {
    // a picture that cannot be read is left to its alt text, as a local page's is
    let fetch = |picture: &str, room: usize| read(picture, room, ContentFailures::default()).ok();
    let document = ngterm_app::documents::markdown_from_bytes(bytes, path, fetch)?;
    Ok(markdown_page::html(&document.markdown, &document.images, STYLE, links))
}

/// The page-scheme folder a picture's bytes are staged in; a PDF file's is [`pdf_page::SEGMENT`].
pub(super) const PICTURE_SEGMENT: &str = "image";

/// A picture or PDF file, staged for the one read of its load's address (upstream's `StagedPageSource`): only the
/// newest load stages bytes, and each address answers once.
#[derive(Debug, Default)]
pub(super) struct FileStage(Option<(String, StagedFile)>);

impl FileStage {
    /// Holds `file` under `segment` for load `generation` of page `page` in place of anything staged before, and gives
    /// the address the page reads it from.
    pub(super) fn stage(
        &mut self,
        page: uuid::Uuid,
        segment: &str,
        generation: u64,
        file: StagedFile,
    ) -> Option<url::Url> {
        let url = ngterm_core::html::replica_url(page, &format!("/{segment}/{generation}"))?;
        self.0 = Some((url.path().to_owned(), file));
        Some(url)
    }

    /// The file staged at `path`, once.
    pub(super) fn take(&mut self, path: &str) -> Option<StagedFile> {
        self.0.take_if(|(staged, _)| staged == path).map(|(_, file)| file)
    }

    /// Whether the file staged at `url`, an address of page `page`, still waits for its read.
    pub(super) fn holds(&self, page: uuid::Uuid, url: &url::Url) -> bool {
        ngterm_core::html::replica_url_of(url, page) && self.0.as_ref().is_some_and(|(staged, _)| staged == url.path())
    }

    /// Drops a file no read took, for a page that failed or closed.
    pub(super) fn clear(&mut self) {
        self.0 = None;
    }

    /// The file a read of `uri`, a page-scheme address as the app spells it, takes: only an address of page `page`
    /// reaches it.
    pub(super) fn serve(&mut self, page: uuid::Uuid, uri: &str) -> Option<StagedFile> {
        let url = url::Url::parse(uri).ok()?;
        self.holds(page, &url).then(|| self.take(url.path())).flatten()
    }
}

/// Whether `source` shows a picture or PDF file its page scheme serves: a local page's, or one another machine opened.
pub(super) fn serves_staged(source: &HtmlSource) -> bool {
    matches!(source.kind(), HtmlPageKind::Image | HtmlPageKind::Pdf)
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
    use super::*;

    /// A text page runs the text renderer and refuses the browser hand-off; its documents are its bridge's.
    #[test]
    fn a_text_source_runs_the_text_renderer() {
        let source = HtmlSource::Text {
            path: "/tmp/main.go".to_owned(),
            line: Some(2),
        };
        assert_eq!(browser_refusal(&source), Some(errors::TEXT_IN_OVERLAY));
        let unreadable = HtmlSource::Unreadable {
            reason: "unreadable".to_owned(),
        };
        assert_eq!(browser_refusal(&unreadable), Some(errors::UNREADABLE_PAGE));
        assert_eq!(renderer(&source), Some(format!("{};\n{ESCAPE}", text_script())));
        let script = text_script();
        let text = script.find(TEXT).expect("text.js");
        let repaint = script.find(TEXT_REPAINT).expect("the repaint fix");
        assert!(repaint < text, "the fix patches Highlight before text.js runs");
        let split = script.find(TEXT_SPLIT).expect("the split fix");
        assert!(
            split < text,
            "the fix patches the code element's writes before text.js runs"
        );
        assert!(script.contains(TEXT_FILE_LIST), "the file list's report");
        let late_press = script.find(TEXT_LATE_PRESS).expect("the late press guard");
        assert!(text < late_press, "the guard wraps a function that text.js sets");
        let caret = script.find(TEXT_CARET).expect("the caret's return");
        let ready = script.rfind("ready: true").expect("the wrapper's ready report");
        assert!(
            text < caret && caret < ready,
            "the field has the keyboard before the page reports ready"
        );
        let style = text_style();
        assert!(style.contains(STYLE) && style.contains(TEXT_STYLE) && style.ends_with(TEXT_NARROW_STYLE));
    }

    fn picture(byte: u8, mime_type: &str) -> StagedFile {
        StagedFile {
            mime_type: mime_type.to_owned(),
            bytes: vec![byte],
        }
    }

    /// Upstream's `ImagePageSourceTests`: a staged picture is served once at its load's address, a newer load's
    /// replaces it, a clear drops it, and no other address gets anything.
    #[test]
    fn a_staged_picture_is_served_once_at_its_loads_address() {
        let page = uuid::Uuid::from_u128(7);
        let mut stage = FileStage::default();
        let url = stage.stage(page, PICTURE_SEGMENT, 2, picture(1, "image/png")).unwrap();
        assert_eq!(
            url.as_str(),
            format!("{}://{page}/image/2", ngterm_core::html::REPLICA_SCHEME)
        );
        assert!(ngterm_core::html::replica_url_of(&url, page));
        assert_eq!(stage.take("/image/3"), None);
        assert_eq!(stage.take("/style.css"), None);
        assert_eq!(stage.take(url.path()), Some(picture(1, "image/png")));
        assert_eq!(stage.take(url.path()), None);

        let older = stage.stage(page, PICTURE_SEGMENT, 3, picture(1, "image/png")).unwrap();
        let newer = stage.stage(page, PICTURE_SEGMENT, 4, picture(2, "image/gif")).unwrap();
        assert_eq!(stage.take(older.path()), None);
        assert_eq!(stage.take(newer.path()), Some(picture(2, "image/gif")));

        let dropped = stage.stage(page, PICTURE_SEGMENT, 5, picture(3, "image/png")).unwrap();
        stage.clear();
        assert_eq!(stage.take(dropped.path()), None);

        let served = stage.stage(page, PICTURE_SEGMENT, 6, picture(4, "image/png")).unwrap();
        let other = ngterm_core::html::replica_url(uuid::Uuid::from_u128(8), served.path()).unwrap();
        assert_eq!(stage.serve(page, other.as_str()), None, "another page's address");
        assert_eq!(stage.serve(page, "not an address"), None);
        assert_eq!(stage.serve(page, served.as_str()), Some(picture(4, "image/png")));
        assert_eq!(stage.serve(page, served.as_str()), None);
    }

    #[test]
    fn a_staged_file_waits_at_its_address_until_its_read() {
        let [page, other] = [7, 8].map(uuid::Uuid::from_u128);
        let mut stage = FileStage::default();
        let older = stage
            .stage(page, pdf_page::SEGMENT, 1, picture(1, pdf_page::MIME))
            .unwrap();
        let newer = stage
            .stage(page, pdf_page::SEGMENT, 2, picture(2, pdf_page::MIME))
            .unwrap();
        assert!(stage.holds(page, &newer));
        assert!(!stage.holds(page, &older) && !stage.holds(other, &newer));
        assert!(stage.serve(page, newer.as_str()).is_some());
        assert!(!stage.holds(page, &newer), "its read took it");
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

    #[test]
    fn only_image_pages_serve_a_picture() {
        assert!(serves_staged(&HtmlSource::Image {
            path: "/a.png".to_owned()
        }));
        assert!(serves_staged(&HtmlSource::Replica {
            path: "/a.png".to_owned(),
            content: ReplicaContent::Image { width: 1, height: 1 },
        }));
        assert!(!serves_staged(&HtmlSource::Replica {
            path: "/a.html".to_owned(),
            content: ReplicaContent::Html,
        }));
        assert!(!serves_staged(&HtmlSource::Markdown {
            path: "/a.md".to_owned()
        }));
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

    /// Upstream's `testAMarkdownReplicaRendersWithItsFetchedPictureAndNoBridge` at the builder: the page's own file
    /// under its kind's cap, then each picture inside its folder there under the shared budget, embedded; a reference
    /// leaving the folder is never asked for.
    #[test]
    fn a_markdown_replica_builds_with_its_fetched_picture() {
        let (doc, shot) = (os("/o/docs/doc.md"), os("/o/docs/shot.png"));
        let markdown = b"# Remote\n\n![s](shot.png) ![x](../outside.png)\n".to_vec();
        let mut asked = Vec::new();
        let html = build_replica_page(
            &doc,
            ReplicaContent::Markdown,
            &mut origin(vec![(doc.clone(), markdown), (shot.clone(), png(40))], &mut asked),
        )
        .map(document)
        .unwrap();
        assert_eq!(
            asked,
            [(doc, markdown_page::MAX_BYTES), (shot, markdown_page::MAX_IMAGE_BYTES)]
        );
        assert!(html.contains("data:image/png;base64,"), "{html}");
        assert!(html.contains("# Remote"));
        assert_eq!(
            renderer(&HtmlSource::Replica {
                path: String::new(),
                content: ReplicaContent::Markdown
            }),
            Some(format!("{};\n{ESCAPE}", script()))
        );
    }

    /// Upstream's `replicaLinkSource` at the builder: the requested file there under the Markdown cap, built with its
    /// links kept and its picture read there; a refusal keeps the reason that machine gave, and a missing file is worded
    /// as the local probe words it.
    #[test]
    fn a_replica_link_page_builds_each_linked_file_from_the_origins_bytes_with_links() {
        let (guide, shot) = (os("/o/docs/sub/guide.md"), os("/o/docs/sub/shot.png"));
        let markdown = b"# Guide\n\n[back](../readme.md) ![s](shot.png)\n".to_vec();
        let mut asked = Vec::new();
        let html = build_replica_link(
            &guide,
            &mut origin(vec![(guide.clone(), markdown), (shot.clone(), png(4))], &mut asked),
        )
        .unwrap();
        assert_eq!(
            asked,
            [
                (guide.clone(), markdown_page::MAX_BYTES),
                (shot, markdown_page::MAX_IMAGE_BYTES)
            ]
        );
        assert!(
            html.contains("data-links=\"local\"") && html.contains("data:image/png;base64,"),
            "{html}"
        );
        let missing = os("/o/docs/missing.md");
        assert_eq!(
            build_replica_link(&missing, &mut origin(Vec::new(), &mut Vec::new())),
            Err(format!("unreadable markdown file: {missing}"))
        );
        let mut refused = |path: &str, _: usize, _: ContentFailures| Err(format!("not a linked markdown file: {path}"));
        assert_eq!(
            build_replica_link(&guide, &mut refused),
            Err(format!("not a linked markdown file: {guide}"))
        );
        let mut plain_asked = Vec::new();
        let plain = build_replica_page(
            &guide,
            ReplicaContent::Markdown,
            &mut origin(vec![(guide.clone(), b"[b](b.md)".to_vec())], &mut plain_asked),
        )
        .map(document)
        .unwrap();
        assert!(!plain.contains("data-links"), "{plain}");
    }

    /// An image or document replica builds the page a local one of its kind shows from the fetched bytes, judged here
    /// again; a failed read keeps its reason; an HTML replica loads through its scheme and a text one through its
    /// bridge, never here.
    #[test]
    fn a_content_replica_builds_its_kinds_page_from_fetched_bytes() {
        let path = os("/o/a");
        let build = |content, bytes: Vec<u8>| {
            let mut asked = Vec::new();
            build_replica_page(&path, content, &mut origin(vec![(path.clone(), bytes)], &mut asked))
        };
        let mut asked = Vec::new();
        let picture = build_replica_page(
            &path,
            ReplicaContent::Image { width: 3, height: 1 },
            &mut origin(vec![(path.clone(), png(3))], &mut asked),
        );
        assert_eq!(
            picture,
            Ok(Built::Picture(StagedFile {
                mime_type: "image/png".to_owned(),
                bytes: png(3)
            }))
        );
        assert_eq!(asked, [(path.clone(), ngterm_core::html::image_page::MAX_BYTES)]);
        assert_eq!(
            build(ReplicaContent::Image { width: 1, height: 1 }, b"<svg/>".to_vec()).unwrap_err(),
            format!("not a png, jpg, gif or webp image: {path}")
        );
        let page = build(ReplicaContent::Document, b"<p>review</p>".to_vec())
            .map(document)
            .unwrap();
        assert!(page.contains(document_page::POLICY), "{page}");
        let mut refused =
            |_: &str, _: usize, _: ContentFailures| Err("file is too large for the page: /o/a".to_owned());
        assert_eq!(
            build_replica_page(&path, ReplicaContent::Document, &mut refused).unwrap_err(),
            "file is too large for the page: /o/a"
        );
        for content in [ReplicaContent::Html, ReplicaContent::Text { line: None }] {
            assert_eq!(build(content, Vec::new()).unwrap_err(), errors::REMOTE_FILE);
        }
        let text_replica = HtmlSource::Replica {
            path: path.clone(),
            content: ReplicaContent::Text { line: None },
        };
        assert_eq!(renderer(&text_replica), Some(format!("{};\n{ESCAPE}", text_script())));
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

    /// Every viewer page reports the Esc it left unhandled, a picture with no renderer of its own; a web page owns Esc
    /// and runs no report (#1110).
    #[test]
    fn every_viewer_page_reports_an_unhandled_escape_and_a_web_page_none() {
        let image = HtmlSource::Image {
            path: "/tmp/a.png".to_owned(),
        };
        assert_eq!(renderer(&image), Some(format!(";\n{ESCAPE}")));
        let pdf = HtmlSource::Pdf {
            path: "/tmp/a.pdf".to_owned(),
        };
        assert_eq!(renderer(&pdf), renderer(&image));
        let markdown = HtmlSource::Markdown {
            path: "/tmp/a.md".to_owned(),
        };
        assert!(renderer(&markdown).is_some_and(|script| script.ends_with(ESCAPE)));
        let web = [
            HtmlSource::File {
                path: "/tmp/a.html".to_owned(),
                grant_root: None,
            },
            HtmlSource::Url(url::Url::parse("http://localhost:5001/").unwrap()),
            HtmlSource::Document {
                path: "/tmp/a.html".to_owned(),
            },
        ];
        for source in web {
            assert_eq!(renderer(&source), None, "{source:?}");
        }
        assert!(escape_report(r#"{"escape":true}"#));
        assert!(!escape_report(r#"{"ready":true}"#));
        assert!(!escape_report(r#"{"escape":"yes"}"#));
        assert!(!escape_report("escape"));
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
