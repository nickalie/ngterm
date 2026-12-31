//! The page-serve channel on the origin: the connection a presenter's helper opens back to this machine for one page
//! it was handed (upstream's `PageServeFrames.swift`, `RemotePageResources.swift` and `ControlServer+PageServe.swift`).
//!
//! After `session.overlay.page.serve` admits the helper's claim, its connection carries newline-delimited JSON frames
//! that multiplex the page's resource transfers and its bridge calls by request id. A resource is read here off the
//! main loop, from a file page's own file or from inside its grant, or for an image, Markdown, text or document page
//! the files its kind may read under its kind's cap ([`content`]; a Markdown page under the link grant it was handed
//! with), in chunks of at most [`MAX_CHUNK_BYTES`]; a log page's end goes as the raw tail bytes a local page would read
//! (`log.tail`, upstream's `serveLog`), or `log.unchanged` while the file keeps the stamp the presenter names; a file
//! page's bridge request runs here against the page's place at that moment, as a local page's request would, except
//! `session.close.checked`, which is refused, and a content page has no bridge. The helper's
//! connection closing parks the page for the next presenter (an extension beyond upstream, which ends it), and sending
//! what a helper never sends ends the page; either way the presenter stays.
//!
//! The frontend owns the connection: it hands the core each adopted one as a [`PageChannel`], calls
//! [`PageServeStream::take`] with every line on the connection's own thread (a cancel applies at once and a request
//! past its limit is refused at once, so nothing there waits), posts the [`PageServeWork`] it returns to the main loop,
//! and runs the request a bridge call hands back ([`PageServeCall`]).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use ngterm_proto::command::SessionCmd;
use ngterm_proto::{Command, Request, Response};
use serde::Deserialize as _;
use serde_json::Value;
use uuid::Uuid;

use super::companion_page::{CompanionPageRuntime, CompanionPageServing};
use super::frames::{self, FrameError};
use crate::bounded_file::FileStamp;
use crate::html::bridge::{self, HtmlBridgePage};
use crate::html::markdown_page::MarkdownLinkGrant;
use crate::html::text_page::{self, TextLog};
use crate::html::{self, HtmlSource};
use crate::pane_env::uuid_string;
use crate::{Core, Undelivered};

/// The largest chunk body a transfer sends, and the largest one either side accepts (upstream's `maxChunkBytes`).
pub const MAX_CHUNK_BYTES: usize = 64 * 1024;
/// The longest line either side accepts: a presentation frame's (upstream's `PageServeCodec.maxFrameBytes`).
pub const MAX_FRAME_BYTES: usize = frames::MAX_FRAME_BYTES;
/// Lines the channel's writer holds before a non-blocking send is refused (upstream's `pageServeLimits`).
pub const MAX_PENDING_LINES: usize = 8;
/// How long one blocked write may take before the helper counts as stalled.
pub const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
/// Resource transfers a channel takes in at once (upstream's `pageServeResourceLimit`).
pub const RESOURCE_LIMIT: usize = 8;
/// Bridge calls a channel takes in at once (upstream's `pageServeBridgeLimit`).
pub const BRIDGE_LIMIT: usize = 8;

/// The failure a request past its kind's limit gets (upstream's `PageServeFrame.busy`).
pub const BUSY: &str = "too many requests in flight";
/// The failure that ends a transfer the presenter cancelled (upstream's `PageServeFrame.cancelled`).
pub const CANCELLED: &str = "cancelled";
/// The failure of a bridge call the frontend could not run.
pub const CONTROL_UNAVAILABLE: &str = "control is unavailable";
const OUTSIDE_FOLDER: &str = "file is outside the page's folder";
const UNREADABLE: &str = "file cannot be read";
/// A content page's file over its kind's cap (upstream's `contentBody`).
const TOO_LARGE: &str = "file is too large for the page";
/// A content page's picture whose bytes carry no picture signature.
const NOT_A_PICTURE: &str = "not a png, jpg, gif or webp image";
const NOT_A_PDF: &str = "not a pdf file";
/// A content page runs no control request.
const NO_BRIDGE: &str = "this page has no bridge";
/// What a content page's text files are served as.
const TEXT_MIME: &str = "text/plain; charset=utf-8";
const PAGE_CLOSED: &str = "page closed";
/// `session.close.checked` is for local pages only (upstream's `PageServeStream.answer`).
const NO_CHECKED_CLOSE: &str = "session.close.checked is unavailable from a remote page";
/// A URL page companion loads on the other machine with no file of this one's, and its bridge is not served.
const URL_NO_BRIDGE: &str = "a URL page has no bridge";
const ANSWER_TOO_LARGE: &str = "answer too large for the channel";
/// A snapshot channel's answer to anything but the one read of the offered name (upstream's `SnapshotServeStream`).
const NOT_OFFERED: &str = "not offered";
/// An offered file that holds fewer bytes than were offered.
const CHANGED_SINCE_OFFERED: &str = "file changed since it was offered";
/// What a snapshot is served as.
const SNAPSHOT_MIME: &str = "application/octet-stream";
const UNENCODABLE: &str = "reply could not be encoded";
/// A log tail asked of a channel that serves no log page (upstream's `serveLog`).
const NOT_A_LOG_PAGE: &str = "not a log page";

// MARK: - frames

/// One line of a page channel (upstream's `PageServeFrame`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PageServeFrame {
    /// Asks for one of the page's files by its path on the origin.
    Resource {
        id: i64,
        path: String,
    },
    /// Starts a resource's answer; chunks follow, then [`PageServeFrame::End`].
    Head {
        id: i64,
        mime_type: String,
    },
    Chunk {
        id: i64,
        data: Vec<u8>,
    },
    End {
        id: i64,
    },
    /// Ends a resource or bridge request the other side could not serve.
    Failure {
        id: i64,
        error: String,
    },
    /// Withdraws a resource request whose answer is no longer wanted.
    Cancel {
        id: i64,
    },
    /// A page's control request as the raw JSON the page sent: only the origin decodes it, so a presenter on an older
    /// protocol neither refuses nor strips a command or argument it does not know.
    Bridge {
        id: i64,
        request: String,
    },
    /// The origin's raw JSON response, passed to the page as received.
    Reply {
        id: i64,
        response: String,
    },
    /// Asks for a log page's file end, nothing when it still has `stamp` (upstream's `logTail`). Sent only to an
    /// origin listing [`super::hub::PAGE_TEXT_KIND`]: an older one cannot decode it and would end the page.
    LogTail {
        id: i64,
        stamp: Option<FileStamp>,
    },
    /// Starts a log tail's answer with the file's stamp and the offset its bytes start at; chunks of the raw bytes
    /// follow, then [`PageServeFrame::End`].
    LogHead {
        id: i64,
        stamp: FileStamp,
        offset: u64,
    },
    /// Ends a log tail request whose file still has the stamp it named.
    LogUnchanged {
        id: i64,
    },
}

impl PageServeFrame {
    /// The request the frame belongs to.
    #[must_use]
    pub fn id(&self) -> i64 {
        match self {
            Self::Resource { id, .. }
            | Self::Head { id, .. }
            | Self::Chunk { id, .. }
            | Self::End { id }
            | Self::Failure { id, .. }
            | Self::Cancel { id }
            | Self::Bridge { id, .. }
            | Self::Reply { id, .. }
            | Self::LogTail { id, .. }
            | Self::LogHead { id, .. }
            | Self::LogUnchanged { id } => *id,
        }
    }

    /// The frame as a JSON object with its keys sorted, as upstream's encoder writes it.
    fn object(&self) -> BTreeMap<&'static str, Value> {
        let mut object = BTreeMap::new();
        object.insert("id", Value::from(self.id()));
        let stamp = |stamp: &FileStamp| serde_json::to_value(stamp).unwrap_or(Value::Null);
        let (kind, field) = match self {
            Self::Resource { path, .. } => ("resource", Some(("path", Value::from(path.as_str())))),
            Self::Head { mime_type, .. } => ("head", Some(("mimeType", Value::from(mime_type.as_str())))),
            Self::Chunk { data, .. } => ("chunk", Some(("data", Value::from(STANDARD.encode(data))))),
            Self::End { .. } => ("end", None),
            Self::Failure { error, .. } => ("failure", Some(("error", Value::from(error.as_str())))),
            Self::Cancel { .. } => ("cancel", None),
            Self::Bridge { request, .. } => ("bridge", Some(("request", Value::from(request.as_str())))),
            Self::Reply { response, .. } => ("reply", Some(("response", Value::from(response.as_str())))),
            Self::LogTail { stamp: tail, .. } => ("log.tail", tail.as_ref().map(|tail| ("stamp", stamp(tail)))),
            Self::LogHead {
                stamp: head, offset, ..
            } => {
                object.insert("offset", Value::from(*offset));
                ("log.head", Some(("stamp", stamp(head))))
            }
            Self::LogUnchanged { .. } => ("log.unchanged", None),
        };
        object.insert("kind", Value::from(kind));
        if let Some((key, value)) = field {
            object.insert(key, value);
        }
        object
    }

    /// The frame a decoded object spells.
    fn from_object(object: &serde_json::Map<String, Value>) -> Result<Self, String> {
        let id = object
            .get("id")
            .and_then(Value::as_i64)
            .ok_or_else(|| "missing or invalid id".to_owned())?;
        let kind = object
            .get("kind")
            .and_then(Value::as_str)
            .ok_or_else(|| "missing or invalid kind".to_owned())?;
        let text = |key: &str| {
            object
                .get(key)
                .and_then(Value::as_str)
                .map(str::to_owned)
                .ok_or_else(|| format!("missing or invalid {key}"))
        };
        Ok(match kind {
            "resource" => Self::Resource {
                id,
                path: text("path")?,
            },
            "head" => Self::Head {
                id,
                mime_type: text("mimeType")?,
            },
            "chunk" => Self::Chunk {
                id,
                data: STANDARD
                    .decode(text("data")?)
                    .map_err(|error| format!("invalid data: {error}"))?,
            },
            "end" => Self::End { id },
            "failure" => Self::Failure {
                id,
                error: text("error")?,
            },
            "cancel" => Self::Cancel { id },
            "bridge" => Self::Bridge {
                id,
                request: text("request")?,
            },
            "reply" => Self::Reply {
                id,
                response: text("response")?,
            },
            "log.tail" => Self::LogTail {
                id,
                stamp: match object.get("stamp") {
                    None | Some(Value::Null) => None,
                    Some(value) => Some(stamp_of(value)?),
                },
            },
            "log.head" => Self::LogHead {
                id,
                stamp: stamp_of(object.get("stamp").unwrap_or(&Value::Null))?,
                offset: object
                    .get("offset")
                    .and_then(Value::as_u64)
                    .ok_or_else(|| "missing or invalid offset".to_owned())?,
            },
            "log.unchanged" => Self::LogUnchanged { id },
            other => return Err(format!("unknown kind {other}")),
        })
    }
}

/// A frame's file stamp.
fn stamp_of(value: &Value) -> Result<FileStamp, String> {
    FileStamp::deserialize(value).map_err(|error| format!("invalid stamp: {error}"))
}

/// Renders `frame` as one line, newline included (upstream's `PageServeCodec.encode`).
///
/// # Errors
///
/// A chunk body over [`MAX_CHUNK_BYTES`], or a line that would reach [`MAX_FRAME_BYTES`].
pub fn encode(frame: &PageServeFrame) -> Result<Vec<u8>, FrameError> {
    check_chunk(frame)?;
    let mut line = serde_json::to_vec(&frame.object()).map_err(|error| FrameError::Malformed(error.to_string()))?;
    if line.len() >= MAX_FRAME_BYTES {
        return Err(FrameError::Oversize(line.len()));
    }
    line.push(b'\n');
    Ok(line)
}

/// Parses one line, without its newline (upstream's `PageServeCodec.decode`).
///
/// # Errors
///
/// A line over [`MAX_FRAME_BYTES`] (refused before it is parsed), one that is not a frame, or a chunk body over
/// [`MAX_CHUNK_BYTES`].
pub fn decode(line: &[u8]) -> Result<PageServeFrame, FrameError> {
    if line.len() > MAX_FRAME_BYTES {
        return Err(FrameError::Oversize(line.len()));
    }
    let value: Value = serde_json::from_slice(line).map_err(|error| FrameError::Malformed(error.to_string()))?;
    let object = value
        .as_object()
        .ok_or_else(|| FrameError::Malformed("not an object".to_owned()))?;
    let frame = PageServeFrame::from_object(object).map_err(FrameError::Malformed)?;
    check_chunk(&frame)?;
    Ok(frame)
}

fn check_chunk(frame: &PageServeFrame) -> Result<(), FrameError> {
    match frame {
        PageServeFrame::Chunk { data, .. } if data.len() > MAX_CHUNK_BYTES => Err(FrameError::Oversize(data.len())),
        _ => Ok(()),
    }
}

// MARK: - resources

/// The file on this machine a channel's resource request may read, `None` when it may not (upstream's
/// `RemotePageResources.resolve`): with no grant only the page's own file, with a grant any file inside it but not the
/// grant itself. A replica asks by the origin path its scheme URL carries, so a request is an absolute path. Both sides
/// are standardized and their symlinks resolved before the check, so a `..` or a link that escapes the folder is
/// refused. A URL page serves nothing.
///
/// A request on a volume the page's file or grant names neither as its source gives it nor as it resolves (on
/// Windows: another drive, or another server's or share's file) is refused before the file system is asked: resolving
/// it would make Windows open it, and an SMB connection to a server a page chose hands over the user's NTLM
/// credentials. Containment compares the volume in any of its spellings ([`html::strictly_inside`]).
#[must_use]
pub fn resolve(requested: &str, source: &HtmlSource) -> Option<PathBuf> {
    let HtmlSource::File { path, grant_root } = source else {
        return None;
    };
    let requested = Path::new(requested);
    if !requested.is_absolute() {
        return None;
    }
    let named = Path::new(grant_root.as_deref().unwrap_or(path));
    if !same_volume(requested, named) {
        return None;
    }
    let real_named = html::real_path(named);
    let file = html::real_path(requested);
    match grant_root {
        None => (file == real_named).then_some(file),
        Some(_) => html::strictly_inside(&file, &real_named).then_some(file),
    }
}

/// One file a content page may read (upstream's `RemotePageResources.ContentResource`): the file on this machine, the
/// cap it is read under, and what its bytes must be before any of them is sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContentResource {
    pub path: PathBuf,
    pub max_bytes: usize,
    pub check: ContentCheck,
}

/// What a content page's file must hold (upstream's `ContentResource.Check`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContentCheck {
    /// Sent as text, unchecked.
    Text,
    Picture,
    Pdf,
}

impl ContentCheck {
    /// The type `body` is served as, or why it is not served.
    fn mime_type(self, body: &[u8]) -> Result<&'static str, &'static str> {
        match self {
            Self::Text => Ok(TEXT_MIME),
            Self::Picture => html::image_page::mime_type(body).ok_or(NOT_A_PICTURE),
            Self::Pdf if html::pdf_page::is_pdf(body) => Ok(html::pdf_page::MIME),
            Self::Pdf => Err(NOT_A_PDF),
        }
    }
}

/// The file a content page's channel may serve for `requested`, `None` when it may not (upstream's
/// `RemotePageResources.content`): an image, text, document or PDF page reads only its own file; a Markdown page its own file
/// and the pictures inside its folder, symlinks resolved on this machine, served only as pictures whatever their names.
/// With `links`, a Markdown page's Markdown-spelled request is served only through
/// [`html::markdown_page::linked_document`], its own file included, and its pictures come from anywhere in the grant's
/// root. A file or URL page is never served through here ([`resolve`] serves a file page), and a request on another
/// volume is refused before the file system is asked, as there.
#[must_use]
pub fn content(requested: &str, source: &HtmlSource, links: Option<&MarkdownLinkGrant>) -> Option<ContentResource> {
    if let (HtmlSource::Markdown { .. }, Some(grant)) = (source, links) {
        return linked_content(requested, grant);
    }
    let requested = Path::new(requested);
    let (own, max_bytes, check) = match source {
        HtmlSource::Image { path } => (path, html::image_page::MAX_BYTES, ContentCheck::Picture),
        HtmlSource::Text { path, .. } => (path, html::text_page::MAX_BYTES, ContentCheck::Text),
        HtmlSource::Document { path } => (path, html::document_page::MAX_BYTES, ContentCheck::Text),
        HtmlSource::Pdf { path } => (path, html::pdf_page::MAX_BYTES, ContentCheck::Pdf),
        HtmlSource::Markdown { path } => (path, html::markdown_page::MAX_BYTES, ContentCheck::Text),
        HtmlSource::File { .. } | HtmlSource::Url(_) | HtmlSource::Replica { .. } | HtmlSource::Unreadable { .. } => {
            return None;
        }
    };
    let own = Path::new(own);
    if !requested.is_absolute() || !same_volume(requested, own) {
        return None;
    }
    let file = html::real_path(requested);
    if file == html::real_path(own) {
        return Some(ContentResource {
            path: file,
            max_bytes,
            check,
        });
    }
    let HtmlSource::Markdown { .. } = source else {
        return None;
    };
    let folder = own.parent()?;
    html::markdown_page::local_path(&requested.to_string_lossy(), folder).map(|path| ContentResource {
        path,
        max_bytes: html::markdown_page::MAX_IMAGE_BYTES,
        check: ContentCheck::Picture,
    })
}

/// What a link page's channel serves for `requested` (upstream's `linkContent`): a Markdown-spelled request as text only
/// when the grant admits it, anything else only as a picture inside the grant's root.
fn linked_content(requested: &str, grant: &MarkdownLinkGrant) -> Option<ContentResource> {
    let path = Path::new(requested);
    let root = Path::new(&grant.root);
    if !path.is_absolute() || !same_volume(path, root) {
        return None;
    }
    if html::markdown_page::is_markdown(path) {
        return html::markdown_page::linked_document(requested, grant).map(|file| ContentResource {
            path: PathBuf::from(file),
            max_bytes: html::markdown_page::MAX_BYTES,
            check: ContentCheck::Text,
        });
    }
    html::markdown_page::local_path(requested, root).map(|path| ContentResource {
        path,
        max_bytes: html::markdown_page::MAX_IMAGE_BYTES,
        check: ContentCheck::Picture,
    })
}

/// Whether `requested` is on the volume `named` names, as it is spelled or as it resolves.
fn same_volume(requested: &Path, named: &Path) -> bool {
    let volume = html::volume(requested);
    volume == html::volume(named) || volume == html::volume(&html::real_path(named))
}

/// The MIME type of `path` by its extension, as upstream's `UTType` lookup (also the type a `WebView2` page's granted
/// file is served with).
#[must_use]
pub fn mime_type(path: &Path) -> String {
    mime_guess::from_path(path)
        .first_raw()
        .unwrap_or("application/octet-stream")
        .to_owned()
}

// MARK: - the stream

/// A page channel's connection as the frontend hands it over: shareable with the threads that serve files and send
/// replies. Lines go out without their newline.
pub trait PageChannel: Send + Sync {
    /// Queues one line; false when the connection is closing or its queue is full. Never blocks.
    fn send(&self, line: Vec<u8>) -> bool;
    /// Queues one line, waiting while the queue is full; false once the connection is closing. It blocks its thread,
    /// so only a producer off the main loop uses it, one that must not outrun the peer. `undelivered` goes with the line
    /// until it is written.
    fn send_waiting(&self, line: Vec<u8>, undelivered: Undelivered) -> bool;
    /// Closes the connection; idempotent.
    fn shutdown(&self);
}

/// Counts one kind of request a channel took in and has not finished (upstream's `PageServeAdmission`). It never
/// blocks: a request past the limit is refused, so the reader keeps reading the cancels and the close behind it.
#[derive(Debug)]
struct Admission {
    limit: usize,
    taken: AtomicUsize,
}

impl Admission {
    const fn new(limit: usize) -> Self {
        Self {
            limit,
            taken: AtomicUsize::new(0),
        }
    }

    /// Takes a slot; false when all are taken.
    fn try_acquire(&self) -> bool {
        self.taken
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |taken| {
                (taken < self.limit).then_some(taken + 1)
            })
            .is_ok()
    }

    fn release(&self) {
        let released = self
            .taken
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |taken| taken.checked_sub(1));
        if released.is_err() {
            tracing::error!("page channel: a slot released twice");
        }
    }
}

/// The transfers taken in, and those the presenter cancelled since.
#[derive(Debug, Default)]
struct Transfers {
    active: HashSet<i64>,
    cancelled: HashSet<i64>,
}

/// One read the file thread runs: a resource by its path on the origin, or the log page's end.
#[derive(Debug)]
enum FileJob {
    Resource(i64, String),
    LogTail(i64, Option<FileStamp>),
}

impl FileJob {
    fn id(&self) -> i64 {
        match self {
            Self::Resource(id, _) | Self::LogTail(id, _) => *id,
        }
    }
}

/// The queues of the threads behind a stream: one reads files, one writes bridge replies, so a reply waits behind at
/// most the chunks already queued for the writer, never behind a whole file.
#[derive(Default)]
struct Workers {
    files: Option<Sender<FileJob>>,
    replies: Option<Sender<(PageServeFrame, Undelivered)>>,
}

/// The channel of one page this machine handed to the presenter (upstream's `PageServeStream`): it serves the page's
/// files from inside its grant and runs the page's bridge requests here.
pub struct PageServeStream {
    page: Uuid,
    /// Set for one attachment of a page companion, whose channel ends nothing but itself.
    companion: Option<CompanionPageServing>,
    source: HtmlSource,
    /// The link grant the page was handed with; `None` for any other page, a page companion's included.
    links: Option<MarkdownLinkGrant>,
    /// A log page's request, which admits its tail reads; `None` for any other page.
    log: Option<TextLog>,
    channel: Arc<dyn PageChannel>,
    resources: Admission,
    bridges: Admission,
    transfers: Mutex<Transfers>,
    workers: Mutex<Workers>,
    /// Set once the page's end is under way, by whichever side started it, so it is not ended twice.
    ending: AtomicBool,
    /// Set for a file offered for a viewer's `open` rule: one read of it, by its offered name, and nothing else.
    snapshot: Option<SnapshotServing>,
}

/// The file a snapshot channel serves once ([`super::snapshot_offer`]): read from the start for exactly the offered
/// size, so a log that grew since the offer serves the offered bytes and one that shrank fails.
#[derive(Debug)]
pub(crate) struct SnapshotServing {
    pub(crate) file: PathBuf,
    pub(crate) name: String,
    pub(crate) size: u64,
    served: AtomicBool,
}

impl SnapshotServing {
    pub(crate) fn new(file: PathBuf, name: String, size: u64) -> Self {
        Self {
            file,
            name,
            size,
            served: AtomicBool::new(false),
        }
    }
}

impl std::fmt::Debug for PageServeStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PageServeStream")
            .field("page", &self.page)
            .field("ending", &self.ending)
            .finish_non_exhaustive()
    }
}

/// What a line read on a channel's thread leaves for the main loop: a bridge call to run, or the page to end.
#[derive(Debug)]
pub struct PageServeWork {
    stream: Arc<PageServeStream>,
    task: Task,
}

#[derive(Debug)]
enum Task {
    Bridge { id: i64, request: String },
    Fail(&'static str),
}

/// A page's bridge request ready to run: the frontend dispatches `request` in the same main-loop turn and hands the
/// response to `reply`.
#[derive(Debug)]
pub struct PageServeCall {
    pub request: Request,
    pub reply: BridgeReply,
}

/// Where a bridge request's response goes: the channel, as a `reply` frame, off the main loop. Dropped unanswered, it
/// answers [`CONTROL_UNAVAILABLE`], so the call's slot is always freed.
#[derive(Debug)]
pub struct BridgeReply {
    stream: Arc<PageServeStream>,
    id: i64,
    answered: bool,
}

impl BridgeReply {
    /// Whether the channel closed, so that no answer reaches the page.
    #[must_use]
    pub fn is_gone(&self) -> bool {
        self.stream.ending.load(Ordering::SeqCst) || self.stream.lock_workers().replies.is_none()
    }

    /// Sends `response`, raw, as the request's reply. `undelivered` goes with it: a failure in its place, or a channel that
    /// closes first, does not deliver it.
    pub fn answer(mut self, response: &Response, undelivered: Undelivered) {
        self.answered = true;
        match serde_json::to_string(response) {
            Ok(response) => {
                let reply = PageServeFrame::Reply { id: self.id, response };
                self.stream.reply(reply, undelivered);
            }
            Err(_) => self.stream.fail(self.id, UNENCODABLE),
        }
    }
}

impl Drop for BridgeReply {
    fn drop(&mut self) {
        if !self.answered {
            self.stream.fail(self.id, CONTROL_UNAVAILABLE);
        }
    }
}

fn failure(id: i64, error: &str) -> PageServeFrame {
    PageServeFrame::Failure {
        id,
        error: error.to_owned(),
    }
}

impl PageServeStream {
    /// A stream for `page`, whose source and link grant decide what it serves, over `channel`, with its worker threads
    /// started; `companion` for one attachment of a page companion.
    ///
    /// # Errors
    ///
    /// A worker thread could not be started; the channel is shut then.
    pub(crate) fn start(
        page: Uuid,
        served: ServedPage,
        channel: Arc<dyn PageChannel>,
        companion: Option<CompanionPageServing>,
    ) -> std::io::Result<Arc<Self>> {
        Self::launch(page, served, channel, companion, None)
    }

    /// A stream that serves `snapshot` once under claim `claim`, and refuses every other request (upstream's
    /// `SnapshotServeStream`).
    ///
    /// # Errors
    ///
    /// As [`Self::start`].
    pub(crate) fn start_snapshot(
        claim: Uuid,
        snapshot: SnapshotServing,
        channel: Arc<dyn PageChannel>,
    ) -> std::io::Result<Arc<Self>> {
        let source = HtmlSource::Unreadable {
            reason: NOT_OFFERED.to_owned(),
        };
        Self::launch(claim, ServedPage::unlinked(source), channel, None, Some(snapshot))
    }

    fn launch(
        page: Uuid,
        served: ServedPage,
        channel: Arc<dyn PageChannel>,
        companion: Option<CompanionPageServing>,
        snapshot: Option<SnapshotServing>,
    ) -> std::io::Result<Arc<Self>> {
        let stream = Arc::new(Self {
            page,
            companion,
            source: served.source,
            links: served.links,
            log: served.log,
            channel,
            resources: Admission::new(RESOURCE_LIMIT),
            bridges: Admission::new(BRIDGE_LIMIT),
            transfers: Mutex::new(Transfers::default()),
            workers: Mutex::new(Workers::default()),
            ending: AtomicBool::new(false),
            snapshot,
        });
        let (files, file_jobs) = mpsc::channel();
        let (replies, reply_jobs) = mpsc::channel();
        let file_stream = Arc::clone(&stream);
        let reply_stream = Arc::clone(&stream);
        let spawned = thread::Builder::new()
            .name("ngterm-page-serve-files".to_owned())
            .spawn(move || file_stream.serve_files(&file_jobs))
            .and_then(|_| {
                thread::Builder::new()
                    .name("ngterm-page-serve-replies".to_owned())
                    .spawn(move || reply_stream.send_replies(&reply_jobs))
            });
        if let Err(error) = spawned {
            // the file thread, if it started, ends with its queue's sender
            drop(files);
            stream.channel.shutdown();
            return Err(error);
        }
        *stream.lock_workers() = Workers {
            files: Some(files),
            replies: Some(replies),
        };
        Ok(stream)
    }

    /// The page this channel serves; a snapshot channel's claim.
    #[must_use]
    pub fn page(&self) -> Uuid {
        self.page
    }

    /// Whether the channel serves a file offered for a viewer's `open` rule, not a page.
    #[must_use]
    pub fn serves_snapshot(&self) -> bool {
        self.snapshot.is_some()
    }

    fn lock_transfers(&self) -> MutexGuard<'_, Transfers> {
        self.transfers.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn lock_workers(&self) -> MutexGuard<'_, Workers> {
        self.workers.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Handles one line on the connection's thread (upstream's `take`): a cancel applies at once, a resource request
    /// takes a slot and goes to the file thread, a bridge request takes a slot and goes to the main loop, a request
    /// past its limit is refused at once by id, and anything else ends the page. Nothing here waits, so the cancels
    /// and the close behind a request are always read.
    pub fn take(self: &Arc<Self>, line: &[u8]) -> Option<PageServeWork> {
        let Ok(frame) = decode(line) else {
            return Some(self.work(Task::Fail("a malformed frame")));
        };
        if let Some(snapshot) = &self.snapshot {
            return self.take_snapshot(snapshot, frame);
        }
        match frame {
            PageServeFrame::Cancel { id } => {
                let mut transfers = self.lock_transfers();
                if transfers.active.contains(&id) {
                    transfers.cancelled.insert(id);
                }
                None
            }
            PageServeFrame::Resource { id, path } => self.queue_file(FileJob::Resource(id, path)),
            PageServeFrame::LogTail { id, stamp } => self.queue_file(FileJob::LogTail(id, stamp)),
            PageServeFrame::Bridge { id, request } => {
                if !self.bridges.try_acquire() {
                    return self.refuse(id);
                }
                Some(self.work(Task::Bridge { id, request }))
            }
            PageServeFrame::Head { .. }
            | PageServeFrame::Chunk { .. }
            | PageServeFrame::End { .. }
            | PageServeFrame::Failure { .. }
            | PageServeFrame::Reply { .. }
            | PageServeFrame::LogHead { .. }
            | PageServeFrame::LogUnchanged { .. } => Some(self.work(Task::Fail("a frame only the origin sends"))),
        }
    }

    /// A snapshot channel's line: the one read of the offered name goes to the file thread, every other request is
    /// refused by id, and a frame only the origin sends ends the channel.
    fn take_snapshot(self: &Arc<Self>, snapshot: &SnapshotServing, frame: PageServeFrame) -> Option<PageServeWork> {
        match frame {
            PageServeFrame::Cancel { id } => {
                let mut transfers = self.lock_transfers();
                if transfers.active.contains(&id) {
                    transfers.cancelled.insert(id);
                }
                None
            }
            PageServeFrame::Resource { id, path } => {
                if path != snapshot.name || snapshot.served.swap(true, Ordering::SeqCst) {
                    return self.refuse_with(id, NOT_OFFERED);
                }
                self.queue_file(FileJob::Resource(id, path))
            }
            PageServeFrame::Bridge { id, .. } | PageServeFrame::LogTail { id, .. } => self.refuse_with(id, NOT_OFFERED),
            PageServeFrame::Head { .. }
            | PageServeFrame::Chunk { .. }
            | PageServeFrame::End { .. }
            | PageServeFrame::Failure { .. }
            | PageServeFrame::Reply { .. }
            | PageServeFrame::LogHead { .. }
            | PageServeFrame::LogUnchanged { .. } => Some(self.work(Task::Fail("a frame only the origin sends"))),
        }
    }

    /// Takes a resource slot for `job` and hands it to the file thread, refusing it as busy past the limit.
    fn queue_file(self: &Arc<Self>, job: FileJob) -> Option<PageServeWork> {
        let id = job.id();
        if !self.resources.try_acquire() {
            return self.refuse(id);
        }
        self.lock_transfers().active.insert(id);
        let queued = self
            .lock_workers()
            .files
            .as_ref()
            .is_some_and(|files| files.send(job).is_ok());
        if !queued {
            self.finish_transfer(id);
        }
        None
    }

    fn work(self: &Arc<Self>, task: Task) -> PageServeWork {
        PageServeWork {
            stream: Arc::clone(self),
            task,
        }
    }

    /// Refuses request `id` as busy. A helper past the limit while the writer's queue is full is not reading what it
    /// asked for, so the page ends rather than the reader waiting or the refusals queueing without bound.
    fn refuse(self: &Arc<Self>, id: i64) -> Option<PageServeWork> {
        self.refuse_with(id, BUSY)
    }

    fn refuse_with(self: &Arc<Self>, id: i64, error: &str) -> Option<PageServeWork> {
        let sent = encode(&failure(id, error)).is_ok_and(|line| self.channel.send(without_newline(line)));
        (!sent).then(|| self.work(Task::Fail("more requests than it reads answers to")))
    }

    /// Closes the channel without ending the page, which the caller already did or is doing; the worker threads stop
    /// once their queues drain.
    pub fn shutdown(&self) {
        self.ending.store(true, Ordering::SeqCst);
        self.channel.shutdown();
        self.stop_workers();
    }

    fn stop_workers(&self) {
        let workers = std::mem::take(&mut *self.lock_workers());
        drop(workers);
    }

    /// Queues `frame` for the reply thread, which frees the bridge slot once it is written; with the channel closed
    /// the slot is freed at once.
    fn reply(&self, frame: PageServeFrame, undelivered: Undelivered) {
        let replies = self.lock_workers().replies.clone();
        let queued = replies.is_some_and(|replies| replies.send((frame, undelivered)).is_ok());
        if !queued {
            self.bridges.release();
        }
    }

    /// Ends bridge request `id` with `error`.
    fn fail(&self, id: i64, error: &str) {
        self.reply(failure(id, error), Undelivered::default());
    }

    fn send_replies(&self, jobs: &Receiver<(PageServeFrame, Undelivered)>) {
        for (frame, undelivered) in jobs {
            self.send_tracked(&frame, undelivered);
            self.bridges.release();
        }
    }

    fn serve_files(&self, jobs: &Receiver<FileJob>) {
        for job in jobs {
            let id = job.id();
            match job {
                FileJob::Resource(_, path) => self.transfer(id, &path),
                FileJob::LogTail(_, stamp) => self.transfer_log(id, stamp.as_ref()),
            }
            self.finish_transfer(id);
        }
    }

    /// Serves a log page's end (upstream's `transferLog`): read only from the claimed log page's own file, within the
    /// tail cap whatever the file's size, the byte before the window included. The presenter builds the snapshot from
    /// the raw bytes, so rotation, truncation and binary ends read as they do locally.
    fn transfer_log(&self, id: i64, stamp: Option<&FileStamp>) {
        let (HtmlSource::Text { path, .. }, Some(_)) = (&self.source, self.log) else {
            self.send_waiting(&failure(id, NOT_A_LOG_PAGE));
            return;
        };
        if self.cancelled(id) {
            self.send_waiting(&failure(id, CANCELLED));
            return;
        }
        let read = match crate::bounded_file::read_tail(Path::new(path), text_page::MAX_TAIL_BYTES as u64, stamp) {
            Err(_) => {
                self.send_waiting(&failure(id, UNREADABLE));
                return;
            }
            Ok(None) => {
                self.send_waiting(&PageServeFrame::LogUnchanged { id });
                return;
            }
            Ok(Some(read)) => read,
        };
        let head = PageServeFrame::LogHead {
            id,
            stamp: read.stamp,
            offset: read.offset,
        };
        if self.send_waiting(&head) {
            self.send_chunks(id, &read.data);
        }
    }

    /// Sends `body` as chunks then the end, stopping with a cancelled failure when the presenter withdrew request `id`.
    fn send_chunks(&self, id: i64, body: &[u8]) {
        for chunk in body.chunks(MAX_CHUNK_BYTES) {
            if self.cancelled(id) {
                self.send_waiting(&failure(id, CANCELLED));
                return;
            }
            if !self.send_waiting(&PageServeFrame::Chunk {
                id,
                data: chunk.to_vec(),
            }) {
                return;
            }
        }
        self.send_waiting(&PageServeFrame::End { id });
    }

    fn finish_transfer(&self, id: i64) {
        let mut transfers = self.lock_transfers();
        transfers.active.remove(&id);
        transfers.cancelled.remove(&id);
        drop(transfers);
        self.resources.release();
    }

    fn cancelled(&self, id: i64) -> bool {
        self.lock_transfers().cancelled.contains(&id)
    }

    /// Serves one resource. Every admitted transfer ends in exactly one terminal frame, a cancelled one too, so the
    /// presenter frees its request slot only once this side has.
    fn transfer(&self, id: i64, path: &str) {
        if self.cancelled(id) {
            self.send_waiting(&failure(id, CANCELLED));
            return;
        }
        if let Some(snapshot) = &self.snapshot {
            self.transfer_snapshot(id, snapshot);
            return;
        }
        if let Some(resource) = content(path, &self.source, self.links.as_ref()) {
            self.transfer_content(id, &resource);
            return;
        }
        let Some(file) = resolve(path, &self.source) else {
            self.send_waiting(&failure(id, OUTSIDE_FOLDER));
            return;
        };
        let opened = File::open(&file).and_then(|handle| Ok((handle.metadata()?.is_file(), handle)));
        let Ok((true, mut handle)) = opened else {
            self.send_waiting(&failure(id, UNREADABLE));
            return;
        };
        let head = PageServeFrame::Head {
            id,
            mime_type: mime_type(&file),
        };
        if !self.send_waiting(&head) {
            return;
        }
        while !self.cancelled(id) {
            let mut data = Vec::with_capacity(MAX_CHUNK_BYTES);
            match (&mut handle).take(MAX_CHUNK_BYTES as u64).read_to_end(&mut data) {
                Err(_) => {
                    self.send_waiting(&failure(id, UNREADABLE));
                    return;
                }
                Ok(0) => {
                    self.send_waiting(&PageServeFrame::End { id });
                    return;
                }
                Ok(_) => {
                    if !self.send_waiting(&PageServeFrame::Chunk { id, data }) {
                        return;
                    }
                }
            }
        }
        self.send_waiting(&failure(id, CANCELLED));
    }

    /// Serves the offered file (upstream's `SnapshotServeStream.transfer`): exactly its offered size from its start, as
    /// raw bytes.
    fn transfer_snapshot(&self, id: i64, snapshot: &SnapshotServing) {
        let body = match crate::bounded_file::read_prefix(&snapshot.file, snapshot.size) {
            Ok(Some(body)) => body,
            Ok(None) => {
                self.send_waiting(&failure(id, CHANGED_SINCE_OFFERED));
                return;
            }
            Err(_) => {
                self.send_waiting(&failure(id, UNREADABLE));
                return;
            }
        };
        if self.cancelled(id) {
            self.send_waiting(&failure(id, CANCELLED));
            return;
        }
        let head = PageServeFrame::Head {
            id,
            mime_type: SNAPSHOT_MIME.to_owned(),
        };
        if self.send_waiting(&head) {
            self.send_chunks(id, &body);
        }
    }

    /// Serves a content page's file (upstream's `contentBody`): read whole under its kind's cap through one checked
    /// descriptor, and a picture or a PDF file sent only when its bytes carry the signature, so a Markdown page sends text only
    /// for its own file or the documents its link grant admits.
    fn transfer_content(&self, id: i64, resource: &ContentResource) {
        let body = match crate::bounded_file::read(&resource.path, resource.max_bytes) {
            Ok(body) => body,
            Err(crate::bounded_file::Failure::TooLarge) => {
                self.send_waiting(&failure(id, TOO_LARGE));
                return;
            }
            Err(crate::bounded_file::Failure::Unreadable) => {
                self.send_waiting(&failure(id, UNREADABLE));
                return;
            }
        };
        let mime_type = match resource.check.mime_type(&body) {
            Ok(mime_type) => mime_type,
            Err(refusal) => {
                self.send_waiting(&failure(id, refusal));
                return;
            }
        };
        let head = PageServeFrame::Head {
            id,
            mime_type: mime_type.to_owned(),
        };
        if self.send_waiting(&head) {
            self.send_chunks(id, &body);
        }
    }

    /// Sends `frame`, waiting for room; false once the channel is closing. A frame too large for one line goes back as
    /// a failure, so the page learns why and the channel stays.
    fn send_waiting(&self, frame: &PageServeFrame) -> bool {
        self.send_tracked(frame, Undelivered::default())
    }

    /// [`Self::send_waiting`] for a frame that `undelivered` goes with.
    fn send_tracked(&self, frame: &PageServeFrame, undelivered: Undelivered) -> bool {
        if let Ok(line) = encode(frame) {
            return self.channel.send_waiting(without_newline(line), undelivered);
        }
        // before the failure goes out: its reader can ask again at once
        drop(undelivered);
        encode(&failure(frame.id(), ANSWER_TOO_LARGE))
            .is_ok_and(|line| self.channel.send_waiting(without_newline(line), Undelivered::default()))
    }
}

fn without_newline(mut line: Vec<u8>) -> Vec<u8> {
    line.pop();
    line
}

// MARK: - the origin's channels

/// The pages whose claim was answered and the channels adopted for them (upstream's `pendingPageClaims` and
/// `pageServeStreams`), and the claim expiries the frontend owes.
#[derive(Debug, Default)]
pub(crate) struct PageServeRuntime {
    /// Pages whose claim was answered `ok` and whose connection is not adopted yet, with what each serves as it was
    /// handed over.
    pending_claims: HashMap<Uuid, ServedPage>,
    streams: HashMap<Uuid, Arc<PageServeStream>>,
    /// Claim expiry runs the frontend owes, each after its delay.
    pub(super) expiries: Vec<Duration>,
    /// The page companions' attachments.
    pub(super) companions: CompanionPageRuntime,
    /// The files offered for viewers' `open` rules.
    pub(crate) snapshots: super::snapshot_offer::SnapshotOffers,
}

impl PageServeRuntime {
    /// Records the claim of `page` answered `ok`.
    pub(crate) fn claimed(&mut self, page: Uuid, served: ServedPage) {
        self.pending_claims.insert(page, served);
    }
}

/// What a handed-over page's channel serves, as the page was handed over (upstream's `PageServeClaim`): its source,
/// its link grant, which a presenter that cannot follow links was handed none of, and a log page's request, which
/// admits its tail reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServedPage {
    pub source: HtmlSource,
    pub links: Option<MarkdownLinkGrant>,
    pub log: Option<TextLog>,
}

impl ServedPage {
    /// A page served with no link grant and no log.
    #[must_use]
    pub fn unlinked(source: HtmlSource) -> Self {
        Self {
            source,
            links: None,
            log: None,
        }
    }
}

impl Core {
    /// Takes over the connection of a page whose claim was just answered `ok` (upstream's `adoptPageServeStream`).
    /// A page that ended between its claim and now gets no channel: its connection is shut and `None` comes back. A page
    /// companion's claim is adopted as its own attachment, keyed by the claim.
    pub fn adopt_page_serve_stream(
        &mut self,
        page: &str,
        channel: Arc<dyn PageChannel>,
    ) -> Option<Arc<PageServeStream>> {
        let page = frames::parse_uuid(page);
        if let Some(serving) = page.and_then(|claim| self.remote.page_serve.companions.take_claim(claim)) {
            return self.adopt_companion_page_stream(serving, channel);
        }
        if let Some(claim) = page
            && let Some(serving) = self.remote.page_serve.snapshots.take_claim(claim)
        {
            return self.adopt_snapshot_stream(claim, serving, channel);
        }
        let served = page.and_then(|page| self.remote.page_serve.pending_claims.remove(&page));
        let (Some(page), Some(served)) = (page, served) else {
            channel.shutdown();
            return None;
        };
        if self.remote_page_place(page).is_none() {
            channel.shutdown();
            return None;
        }
        match PageServeStream::start(page, served, channel, None) {
            Ok(stream) => {
                self.remote.page_serve.streams.insert(page, Arc::clone(&stream));
                Some(stream)
            }
            Err(error) => {
                tracing::error!(%error, "ending a page whose channel could not start");
                self.end_remote_page_anywhere(page);
                None
            }
        }
    }

    /// Takes over a claimed page companion attachment's connection (upstream's `adoptCompanionPageStream`); a page that
    /// closed meanwhile gets none.
    fn adopt_companion_page_stream(
        &mut self,
        serving: CompanionPageServing,
        channel: Arc<dyn PageChannel>,
    ) -> Option<Arc<PageServeStream>> {
        let Some(served) = self
            .served_companion_page(serving.session, serving.page)
            .map(|overlay| ServedPage {
                links: overlay.markdown_links.clone(),
                ..ServedPage::unlinked(overlay.source.clone())
            })
        else {
            channel.shutdown();
            return None;
        };
        match PageServeStream::start(serving.page, served, channel, Some(serving)) {
            Ok(stream) => {
                let streams = &mut self.remote.page_serve.companions.streams;
                streams.insert(serving.claim, Arc::clone(&stream));
                Some(stream)
            }
            Err(error) => {
                tracing::error!(%error, "a page companion's channel could not start");
                None
            }
        }
    }

    /// Runs what a channel's thread left for the main loop: a bridge request against the page where it sits now,
    /// handed back to run in this same turn (so one queued before its page closed or moved never runs against the old
    /// place), or the page's end.
    pub fn page_serve_work(&mut self, work: PageServeWork) -> Option<PageServeCall> {
        let PageServeWork { stream, task } = work;
        match task {
            Task::Fail(reason) => {
                self.fail_page_serve(&stream, reason);
                None
            }
            Task::Bridge { id, request } => self.page_serve_bridge(stream, id, &request),
        }
    }

    fn page_serve_bridge(&mut self, stream: Arc<PageServeStream>, id: i64, request: &str) -> Option<PageServeCall> {
        if stream.companion.is_some() && matches!(stream.source, HtmlSource::Url(_)) {
            stream.fail(id, URL_NO_BRIDGE);
            return None;
        }
        if !matches!(stream.source, HtmlSource::File { .. } | HtmlSource::Url(_)) {
            stream.fail(id, NO_BRIDGE);
            return None;
        }
        let place = match &stream.companion {
            Some(serving) => self.companion_page_place(serving),
            None => self.remote_page_place(stream.page),
        };
        let Some(place) = place else {
            stream.fail(id, PAGE_CLOSED);
            return None;
        };
        let origin = HtmlBridgePage {
            window: Some(uuid_string(place.window)),
            session: place.session,
            pane: place.pane,
        };
        match bridge::request(request.as_bytes(), &origin) {
            Ok(request) if request.cmd == Command::Session(SessionCmd::CloseChecked) => {
                stream.fail(id, NO_CHECKED_CLOSE);
                None
            }
            Ok(request) => Some(PageServeCall {
                request,
                reply: BridgeReply {
                    stream,
                    id,
                    answered: false,
                },
            }),
            Err(refusal) => {
                stream.fail(id, &refusal.message);
                None
            }
        }
    }

    /// A channel sent what a helper never sends, or more than it reads: its page ends, the presenter stays.
    fn fail_page_serve(&mut self, stream: &PageServeStream, reason: &str) {
        if stream.ending.swap(true, Ordering::SeqCst) {
            return;
        }
        tracing::error!(reason, "ending a page whose channel misbehaved");
        // a page companion's attachment and a snapshot end alone: the page and its other viewers stay
        if stream.companion.is_none() && stream.snapshot.is_none() {
            self.end_remote_page_anywhere(stream.page);
        }
        stream.shutdown();
    }

    /// A channel's connection closed (upstream's `PageServeStream.closed`): a page whose end was not already under way
    /// is parked and its presenter told to drop it, as nobody is left to load it there (upstream ends it); the next
    /// presenter is handed it again. A claim whose reply never reached the helper closes this way too. A page
    /// companion's attachment closing ends nothing but itself.
    pub fn page_serve_closed(&mut self, stream: &Arc<PageServeStream>) {
        if stream.snapshot.is_some() {
            self.snapshot_stream_closed(stream);
            stream.stop_workers();
            return;
        }
        if let Some(serving) = &stream.companion {
            let streams = &mut self.remote.page_serve.companions.streams;
            if streams
                .get(&serving.claim)
                .is_some_and(|held| Arc::ptr_eq(held, stream))
            {
                streams.remove(&serving.claim);
            }
            stream.stop_workers();
            return;
        }
        let streams = &mut self.remote.page_serve.streams;
        if streams.get(&stream.page).is_some_and(|held| Arc::ptr_eq(held, stream)) {
            streams.remove(&stream.page);
        }
        stream.stop_workers();
        if stream.ending.load(Ordering::SeqCst) {
            return;
        }
        self.park_remote_page_anywhere(stream.page);
    }

    /// A page handed to the presenter ended: its channel, if one was adopted, is shut once, and a claim not adopted yet
    /// is forgotten (upstream's `RemotePageEnds.onEnd`).
    pub(super) fn shut_page_serve_channel(&mut self, page: Uuid) {
        self.remote.page_serve.pending_claims.remove(&page);
        if let Some(stream) = self.remote.page_serve.streams.remove(&page) {
            stream.shutdown();
        }
    }

    /// The claim expiry runs armed since the last take, each after its delay (upstream's `schedulePageClaimExpiry`).
    pub fn take_page_claim_expiries(&mut self) -> Vec<Duration> {
        std::mem::take(&mut self.remote.page_serve.expiries)
    }

    /// Whether a channel is adopted for `page`.
    #[must_use]
    pub fn page_serve_adopted(&self, page: Uuid) -> bool {
        self.remote.page_serve.streams.contains_key(&page)
    }
}

#[cfg(test)]
#[path = "page_serve_tests.rs"]
mod tests;
