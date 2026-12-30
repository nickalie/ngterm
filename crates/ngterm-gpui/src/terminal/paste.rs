//! Pastes and drops (upstream's `GhosttySurfaceView+Paste.swift` and `PasteTransfer.swift`): Ctrl+V or Cmd-V, Edit ▸
//! Paste, `session paste` and a drop of files all go through [`paste`], which applies the one precedence
//! ([`PasteOffer`]): files and folders insert as shell-escaped paths, else text as text, else a clipboard image is saved
//! as a PNG and its path inserted. What the pane's program cannot open where it runs is copied there first: an image
//! for a local program is staged on this machine ([`staging`]), files or an image for a remote pane's program go to
//! its origin's `paste receive` over ssh ([`send`]), off the UI thread; the row's panel shows the copy and why a paste
//! inserted nothing ([`PasteNotice`]). One paste copies at a time per terminal.
//!
//! The clipboard's offer per OS: macOS and Windows hand GPUI's clipboard item its file list (`NSFilenamesPboardType`,
//! `CF_HDROP`) and its image (PNG/TIFF, `CF_DIB`/PNG, converted to PNG here); Linux's file list is the clipboard's
//! `text/uri-list`, read beside GPUI's item, on Wayland and X11 alike. A drop's offer is GPUI's external paths.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use gpui_kit::{App, ClipboardEntry, ClipboardItem, Context, ExternalPaths, Global};
use ngterm_core::paste_transfer::send::{InputRunner, origin_dialect, send};
use ngterm_core::paste_transfer::staging::{PasteStaging, default_root};
use ngterm_core::paste_transfer::{PasteAction, PasteNotice, PasteOffer, PasteRoute, PasteUrl, PathDialect};
use ngterm_core::paths::ProcessEnv;
use ngterm_core::remote::tree::ProcessRemoteRunner;
use ngterm_host::PasteOutcome;
use ngterm_term::{ClipboardLocation, PasteSource};

use super::{Shared, Terminal, TerminalEvent};

/// The refusal of a paste while an earlier one still copies.
pub const STILL_COPYING: &str = "a paste is still copying";
/// The refusal of a paste whose terminal is gone or replaced before its copy answered.
pub const NOT_REALIZED: &str = "session not realized";
/// The refusal of a paste into a pane another machine leads (upstream's `PaneLead.coveredRefusal`).
pub const COVERED: &str = "pane is covered while another machine leads it; take the lead first (session lead)";

const URI_LIST: &str = "text/uri-list";
const PNG_MIME: &str = "image/png";

/// Where pastes are staged and how files reach an origin; the app's defaults unless a test sets its own.
pub struct PasteTransfer {
    pub staging_root: PathBuf,
    pub runner: Arc<dyn InputRunner>,
}

impl Global for PasteTransfer {}

impl Default for PasteTransfer {
    fn default() -> Self {
        Self {
            staging_root: default_root(&ProcessEnv),
            runner: Arc::new(ProcessRemoteRunner),
        }
    }
}

/// Where pastes are staged now, and how files reach an origin.
pub(crate) fn transfer(cx: &mut App) -> (PathBuf, Arc<dyn InputRunner>) {
    let transfer = cx.default_global::<PasteTransfer>();
    (transfer.staging_root.clone(), Arc::clone(&transfer.runner))
}

/// What the clipboard `item` offers, with Linux's `uri_list` and `png` read per MIME beside it.
#[must_use]
pub fn clipboard_offer(item: Option<&ClipboardItem>, uri_list: Option<&str>, png: Option<&[u8]>) -> PasteOffer {
    let mut urls: Vec<PasteUrl> = uri_list.map(PasteUrl::from_uri_list).unwrap_or_default();
    let mut image = None;
    for entry in item.map(ClipboardItem::entries).unwrap_or_default() {
        match entry {
            ClipboardEntry::ExternalPaths(paths) if urls.is_empty() => {
                urls = paths.paths().iter().cloned().map(PasteUrl::File).collect();
            }
            ClipboardEntry::Image(picture) if image.is_none() => image = png_of(picture),
            _ => {}
        }
    }
    PasteOffer::new(
        urls,
        item.and_then(ClipboardItem::text),
        image.or_else(|| png.map(<[u8]>::to_vec)),
    )
}

/// What a drop of `paths` offers.
#[must_use]
pub fn drop_offer(paths: &ExternalPaths) -> PasteOffer {
    PasteOffer::new(paths.paths().iter().cloned().map(PasteUrl::File).collect(), None, None)
}

/// A clipboard image as PNG bytes: a PNG as it is, any other format the image library decodes converted (a TIFF on
/// macOS, Windows' `CF_DIB` bitmap); `None` for one it cannot decode.
fn png_of(image: &gpui_kit::Image) -> Option<Vec<u8>> {
    if image.format == gpui_kit::ImageFormat::Png {
        return Some(image.bytes.clone());
    }
    let decoded = image::load_from_memory(&image.bytes).ok()?;
    let mut png = Vec::new();
    decoded
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .ok()?;
    Some(png)
}

/// The standard clipboard's offer: GPUI's item, and on Linux its `text/uri-list` and `image/png` beside it, as GPUI's
/// item there carries neither a file list nor an image a program wrote per MIME.
pub(crate) fn read_clipboard(cx: &App) -> PasteOffer {
    let item = super::selection_clipboard::read(ClipboardLocation::Standard, cx);
    let contents = if cfg!(target_os = "linux") {
        let wanted = [URI_LIST.to_owned(), PNG_MIME.to_owned()];
        super::selection_clipboard::read_mimes(ClipboardLocation::Standard, &wanted, cx).unwrap_or_default()
    } else {
        Vec::new()
    };
    let find = |mime: &str| contents.iter().find(|content| content.mime == mime);
    let uri_list = find(URI_LIST).map(|content| String::from_utf8_lossy(&content.data).into_owned());
    clipboard_offer(
        item.as_ref(),
        uri_list.as_deref(),
        find(PNG_MIME).map(|content| content.data.as_slice()),
    )
}

/// The dialect of the paths the pane's program reads: its origin's for a remote pane, else this machine's.
fn dialect(shared: &Shared) -> PathDialect {
    shared
        .spec
        .remote_host
        .as_deref()
        .map_or_else(PathDialect::local, origin_dialect)
}

/// How each `session.paste` of a terminal stands, by ticket.
#[derive(Debug, Default)]
pub(super) struct Tickets {
    running: HashSet<u64>,
    ended: HashMap<u64, PasteOutcome>,
}

/// The last `session.paste` ticket of any terminal: unique in the process, so a wait that polls another terminal
/// never takes that terminal's outcome.
static LAST_TICKET: AtomicU64 = AtomicU64::new(0);

/// The last copy of any terminal, so the row's panel tells one paste from another.
static LAST_COPY: AtomicU64 = AtomicU64::new(0);

pub(crate) fn next_copy() -> u64 {
    LAST_COPY.fetch_add(1, Ordering::Relaxed) + 1
}

/// The name of an image pasted now, in this machine's time zone.
pub(crate) fn image_name_now() -> String {
    let now = SystemTime::now();
    let seconds = now
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| i64::try_from(since.as_secs()).unwrap_or(i64::MAX));
    PasteOffer::image_name(now, ngterm_core::local_time::offset_at(seconds))
}

/// A new `session.paste` ticket of the terminal.
pub(super) fn open_ticket(shared: &Shared) -> u64 {
    let ticket = LAST_TICKET.fetch_add(1, Ordering::Relaxed) + 1;
    shared.paste_tickets.borrow_mut().running.insert(ticket);
    ticket
}

/// How the paste of `ticket` stands; an ended one is reported once, and one this terminal never issued (its pane
/// got another terminal) ends as never realized.
pub(super) fn ticket_outcome(shared: &Shared, ticket: u64) -> PasteOutcome {
    let mut tickets = shared.paste_tickets.borrow_mut();
    if let Some(outcome) = tickets.ended.remove(&ticket) {
        return outcome;
    }
    // a torn-down terminal never runs its queued paste
    if !tickets.running.contains(&ticket) || shared.is_torn_down() {
        tickets.running.remove(&ticket);
        return PasteOutcome::Refused(NOT_REALIZED.to_owned());
    }
    PasteOutcome::Running
}

/// Ends the paste of `ticket`, if a `session.paste` started it: pasted, or why nothing was.
fn end(shared: &Shared, ticket: Option<u64>, reason: Option<String>) {
    if let Some(ticket) = ticket {
        let outcome = reason.map_or(PasteOutcome::Pasted, PasteOutcome::Refused);
        let mut tickets = shared.paste_tickets.borrow_mut();
        if tickets.running.remove(&ticket) {
            tickets.ended.insert(ticket, outcome);
        }
    }
}

/// Ends a paste that inserted nothing: `session.paste` replies with the reason, a user's paste shows it over the row.
pub(super) fn refuse(shared: &Shared, ticket: Option<u64>, reason: String, cx: &mut Context<Terminal>) {
    if ticket.is_some() {
        end(shared, ticket, Some(reason));
    } else {
        cx.emit(TerminalEvent::Paste {
            copy: next_copy(),
            notice: PasteNotice::Failed(reason),
        });
    }
}

/// Why the terminal takes no paste now (upstream's `pasteRefusal`): another machine leads it, or an earlier paste is
/// still copying.
fn refusal(shared: &Shared) -> Option<String> {
    if shared.lead_covered() {
        return Some(COVERED.to_owned());
    }
    shared.paste_copying.get().then(|| STILL_COPYING.to_owned())
}

/// Pastes the standard clipboard for a user or for `session.paste`'s `ticket`, refused before the clipboard is read
/// while [`refusal`] holds, so a newer clipboard is never read under a running copy (upstream's `pasteClipboard`).
pub(super) fn paste_clipboard(shared: &Shared, ticket: Option<u64>, cx: &mut Context<Terminal>) {
    if let Some(reason) = refusal(shared) {
        refuse(shared, ticket, reason, cx);
        return;
    }
    let offer = read_clipboard(cx);
    paste(shared, &offer, false, ticket, cx);
}

/// Pastes `offer` into the terminal (a `drop`, or a paste from the clipboard): at once when it needs no copy, else
/// once its copy answered; `ticket` is the `session.paste` waiting for its end.
pub(super) fn paste(shared: &Shared, offer: &PasteOffer, drop: bool, ticket: Option<u64>, cx: &mut Context<Terminal>) {
    if let Some(reason) = refusal(shared) {
        refuse(shared, ticket, reason, cx);
        return;
    }
    // libghostty drops a read-only terminal's paste without a word
    if shared.is_readonly() {
        end(shared, ticket, None);
        return;
    }
    let host = shared.spec.remote_host.clone();
    match offer.route(host.is_some()) {
        PasteRoute::AsIs => {
            let Some(text) = offer.as_is_text(dialect(shared)) else {
                end(shared, ticket, None);
                return;
            };
            // only the clipboard's own text may go as a Kitty paste event, which has the program read the clipboard
            let source = match offer.action() {
                Some(PasteAction::Text(_)) if !drop => PasteSource::Clipboard,
                _ => PasteSource::Text,
            };
            let Some(pane) = shared.pane() else {
                refuse(shared, ticket, NOT_REALIZED.to_owned(), cx);
                return;
            };
            match insert(shared, &pane, &text, source, ClipboardLocation::Standard) {
                Some(reason) => refuse(shared, ticket, reason, cx),
                None => end(shared, ticket, None),
            }
        }
        PasteRoute::StageHere | PasteRoute::SendToOrigin => copy(shared, offer.clone(), host, ticket, cx),
    }
}

/// Pastes `text` for `session.paste.text` (upstream's `insertPasted`): as text, never a Kitty paste event, so the
/// program never reads the clipboard.
pub(super) fn paste_text(shared: &Shared, text: &str) -> Result<(), String> {
    let pane = shared
        .pane()
        .filter(|_| shared.is_realized())
        .ok_or_else(|| NOT_REALIZED.to_owned())?;
    if let Some(reason) = refusal(shared) {
        return Err(reason);
    }
    // libghostty drops a read-only terminal's paste without a word
    if shared.is_readonly() {
        return Ok(());
    }
    insert(shared, &pane, text, PasteSource::Text, ClipboardLocation::Standard).map_or(Ok(()), Err)
}

/// Inserts `text` as a confirmed paste, as upstream and the GTK build complete libghostty's unsafe-paste confirmation;
/// the reason the pane took none of it.
pub(super) fn insert(
    shared: &Shared,
    pane: &ngterm_term::Pane,
    text: &str,
    source: PasteSource,
    location: ClipboardLocation,
) -> Option<String> {
    use ngterm_term::PaneError;
    let error = pane.paste(text, source, location, true).err()?;
    tracing::warn!(target: "ngterm::surface", key = shared.key, %error, "paste failed");
    matches!(error, PaneError::OlderOrigin | PaneError::Backpressure).then(|| error.to_string())
}

/// Copies `offer` to where the pane's program runs (`host`, else here), then inserts the path text.
fn copy(shared: &Shared, offer: PasteOffer, host: Option<String>, ticket: Option<u64>, cx: &mut Context<Terminal>) {
    let Some(pane) = shared.pane() else {
        refuse(shared, ticket, NOT_REALIZED.to_owned(), cx);
        return;
    };
    shared.paste_copying.set(true);
    let copy = next_copy();
    if let Some(host) = &host {
        cx.emit(TerminalEvent::Paste {
            copy,
            notice: PasteNotice::Copying { host: host.clone() },
        });
    }
    let (root, runner) = transfer(cx);
    let name = image_name_now();
    let work = cx.background_executor().spawn(async move {
        if let Some(host) = host {
            return send(runner.as_ref(), &host, &offer, &name);
        }
        PasteStaging::new(root)
            .stage_image(offer.image().unwrap_or_default(), &name)
            .map(|path| PathDialect::local().escape(&path))
            .map_err(|error| error.to_string())
    });
    let original = Rc::downgrade(&pane);
    let sink = shared.paste_sink.borrow().clone();
    cx.spawn(async move |this, cx| {
        let copied = work.await;
        let copy_end = copied
            .as_ref()
            .err()
            .cloned()
            .map_or(PasteNotice::Done, PasteNotice::Failed);
        let delivered = this.update(cx, |this, cx| {
            let shared = Rc::clone(this.shared());
            shared.paste_copying.set(false);
            let reason = finish(&shared, &original, copied);
            end(&shared, ticket, reason.clone());
            let notice = reason.map_or(PasteNotice::Done, PasteNotice::Failed);
            cx.emit(TerminalEvent::Paste { copy, notice });
        });
        if delivered.is_err()
            && let Some(sink) = sink
        {
            sink(copy, copy_end);
        }
    })
    .detach();
}

/// Inserts a copy's answer into the pane it was made for; the reason it inserted nothing.
fn finish(
    shared: &Shared,
    original: &std::rc::Weak<ngterm_term::Pane>,
    copied: Result<String, String>,
) -> Option<String> {
    let text = match copied {
        Ok(text) => text,
        Err(reason) => return Some(reason),
    };
    // a replacement or teardown during the copy must not receive the late input
    let (Some(current), Some(original)) = (shared.pane(), original.upgrade()) else {
        return Some(NOT_REALIZED.to_owned());
    };
    if !Rc::ptr_eq(&current, &original) {
        return Some(NOT_REALIZED.to_owned());
    }
    if shared.is_readonly() {
        return None;
    }
    // a lead another machine took during the copy would drop the insert unseen
    if shared.lead_covered() {
        return Some(COVERED.to_owned());
    }
    insert(shared, &current, &text, PasteSource::Text, ClipboardLocation::Standard)
}

#[cfg(test)]
#[path = "paste_tests.rs"]
pub(crate) mod tests;
