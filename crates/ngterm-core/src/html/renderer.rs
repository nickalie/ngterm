//! Trusted document rendering, isolated from authored page JavaScript (upstream's `MarkdownAssets`), and what a page
//! that another machine opened is built from: the renderers and their stylesheets, the document of each kind built from
//! the bytes its machine serves, and the one read of a staged picture or PDF file. Shared by the desktop's web engines
//! and the mobile apps' web views; each runs the renderers in a world of their own, with the page's own JavaScript off.

use super::{HtmlPageKind, HtmlSource, ReplicaContent, errors, markdown_page, pdf_page};
use crate::remote::replica_page::ContentFailures;

pub const WORLD: &str = "ngterm-markdown";
pub const STYLE: &str = include_str!("../../../../resources/markdown/page.css");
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
#[must_use]
pub fn script() -> String {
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
#[must_use]
pub fn text_script() -> String {
    let handler = super::text_bridge::HANDLER;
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
#[must_use]
pub fn text_style() -> String {
    format!("{STYLE}\n{TEXT_STYLE}\n{TEXT_NARROW_STYLE}")
}

/// The renderer `source` runs, at document end, in the backend's named helper world; `None` for a page with none. A
/// replica runs its kind's, which a page built here needs as a local one does (upstream's `installScripts` by kind).
/// Every viewer page (a picture, Markdown, text or PDF) also runs `page-escape.js`, which reports through the text page's
/// handler ([`escape_report`]).
#[must_use]
pub fn renderer(source: &HtmlSource) -> Option<String> {
    let renderer = match source.kind() {
        HtmlPageKind::Markdown => script(),
        HtmlPageKind::Text => text_script(),
        HtmlPageKind::Image | HtmlPageKind::Pdf => String::new(),
        _ => return None,
    };
    Some(format!("{renderer};\n{ESCAPE}"))
}

/// Whether a report on the text page's handler is `page-escape.js`'s: an Esc the viewer page left unhandled.
#[must_use]
pub fn escape_report(body: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(body).is_ok_and(|report| report["escape"] == true)
}

/// What a page read on a worker shows: its document, or a picture or PDF file its page serves through the page scheme.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Built {
    Html(String),
    Picture(StagedFile),
    /// Loaded as the page itself, which the engine shows in its PDF viewer.
    Pdf(StagedFile),
}

/// A checked file: its bytes and the type its signature names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StagedFile {
    pub mime_type: String,
    pub bytes: Vec<u8>,
}

#[must_use]
pub fn pdf_file(bytes: Vec<u8>) -> Built {
    Built::Pdf(StagedFile {
        mime_type: pdf_page::MIME.to_owned(),
        bytes,
    })
}

/// How a clicked HTML file's bytes make its page: [`super::document_page::page`] for `WebKit`, or
/// [`super::document_page::chromium_page`].
pub type DocumentBuilder = fn(Vec<u8>) -> Option<String>;

/// A blocking read of a file of the machine that opened a page: its path there, the cap and the failures' wording.
pub type OriginRead<'a> = dyn FnMut(&str, usize, ContentFailures) -> Result<Vec<u8>, String> + 'a;

/// Builds the document of a page another machine opened from the bytes `read` brings from that machine (upstream's
/// `replicaContentPage`), on a worker: `read` takes the file's path there, the cap its read is under and how its failures
/// are worded, and blocks until the origin answered. The bytes are judged again here as a local file's would be, since
/// a file can change between the origin's check and this read; a Markdown page's pictures are read the same way under
/// the page's shared budget. An HTML page loads through its scheme and a text page through its bridge (`text_page`),
/// so neither is built here. An image replica's picture and a PDF file come back as their checked bytes, which the page
/// serves through the page scheme.
///
/// # Errors
///
/// Why the page cannot be shown, worded for it.
pub fn build_replica_page(
    path: &str,
    content: ReplicaContent,
    document: DocumentBuilder,
    read: &mut OriginRead<'_>,
) -> Result<Built, String> {
    let readable = !matches!(content, ReplicaContent::Text { .. });
    let Some((limit, failures)) = super::documents::replica_read(content, path).filter(|_| readable) else {
        return Err(errors::REMOTE_FILE.to_owned());
    };
    let bytes = read(path, limit, failures)?;
    match content {
        ReplicaContent::Html | ReplicaContent::Text { .. } => {
            unreachable!("an HTML or text replica is refused before its read")
        }
        // the origin judged the file already, but its channel checks no pixel count
        ReplicaContent::Image { .. } => {
            let image = super::documents::image_from_bytes(bytes, path)?;
            Ok(Built::Picture(StagedFile {
                mime_type: image.mime_type,
                bytes: image.bytes,
            }))
        }
        ReplicaContent::Markdown => replica_markdown(bytes, path, read, false).map(Built::Html),
        ReplicaContent::Document => super::documents::document_from_bytes(bytes, path, document).map(Built::Html),
        ReplicaContent::Pdf => pdf_page::checked(bytes, &path).map(pdf_file),
    }
}

/// The document a Markdown link page shown here for another machine shows for `requested`, a file there its page scheme
/// was asked for (upstream's `MarkdownPageSource.replicaLinkSource`): read through `read`, where that machine judges it
/// against the grant it froze, under the Markdown cap, and built here with its links kept and its pictures read there.
/// Blocking: a worker's.
///
/// # Errors
///
/// Why the page cannot be shown, worded for it.
pub fn build_replica_link(requested: &str, read: &mut OriginRead<'_>) -> Result<String, String> {
    let Some((limit, failures)) = super::documents::replica_read(ReplicaContent::Markdown, requested) else {
        return Err(errors::REMOTE_FILE.to_owned());
    };
    let bytes = read(requested, limit, failures)?;
    replica_markdown(bytes, requested, read, true)
}

fn replica_markdown(bytes: Vec<u8>, path: &str, read: &mut OriginRead<'_>, links: bool) -> Result<String, String> {
    // a picture that cannot be read is left to its alt text, as a local page's is
    let fetch = |picture: &str, room: usize| read(picture, room, ContentFailures::default()).ok();
    let document = super::documents::markdown_from_bytes(bytes, path, fetch)?;
    Ok(markdown_page::html(&document.markdown, &document.images, STYLE, links))
}

/// The page-scheme folder a picture's bytes are staged in; a PDF file's is [`pdf_page::SEGMENT`].
pub const PICTURE_SEGMENT: &str = "image";

/// A picture or PDF file, staged for the one read of its load's address (upstream's `StagedPageSource`): only the
/// newest load stages bytes, and each address answers once.
#[derive(Debug, Default)]
pub struct FileStage(Option<(String, StagedFile)>);

impl FileStage {
    /// Holds `file` under `segment` for load `generation` of page `page` in place of anything staged before, and gives
    /// the address the page reads it from.
    pub fn stage(&mut self, page: uuid::Uuid, segment: &str, generation: u64, file: StagedFile) -> Option<url::Url> {
        let url = super::replica_url(page, &format!("/{segment}/{generation}"))?;
        self.0 = Some((url.path().to_owned(), file));
        Some(url)
    }

    /// The file staged at `path`, once.
    pub fn take(&mut self, path: &str) -> Option<StagedFile> {
        self.0.take_if(|(staged, _)| staged == path).map(|(_, file)| file)
    }

    /// Whether the file staged at `url`, an address of page `page`, still waits for its read.
    #[must_use]
    pub fn holds(&self, page: uuid::Uuid, url: &url::Url) -> bool {
        super::replica_url_of(url, page) && self.0.as_ref().is_some_and(|(staged, _)| staged == url.path())
    }

    /// Drops a file no read took, for a page that failed or closed.
    pub fn clear(&mut self) {
        self.0 = None;
    }

    /// The file a read of `uri`, a page-scheme address as the app spells it, takes: only an address of page `page`
    /// reaches it.
    pub fn serve(&mut self, page: uuid::Uuid, uri: &str) -> Option<StagedFile> {
        let url = url::Url::parse(uri).ok()?;
        self.holds(page, &url).then(|| self.take(url.path())).flatten()
    }
}

/// Whether `source` shows a picture or PDF file its page scheme serves: a local page's, or one another machine opened.
#[must_use]
pub fn serves_staged(source: &HtmlSource) -> bool {
    matches!(source.kind(), HtmlPageKind::Image | HtmlPageKind::Pdf)
}

#[cfg(test)]
mod tests;
