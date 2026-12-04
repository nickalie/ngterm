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

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use gpui_kit::{App, ClipboardEntry, ClipboardItem, Context, ExternalPaths, Global};
use ngterm_core::paste_transfer::send::{InputRunner, origin_dialect, send};
use ngterm_core::paste_transfer::staging::{PasteStaging, default_root};
use ngterm_core::paste_transfer::{PasteAction, PasteNotice, PasteOffer, PasteRoute, PasteUrl, PathDialect};
use ngterm_core::paths::ProcessEnv;
use ngterm_core::remote::tree::ProcessRemoteRunner;
use ngterm_term::{ClipboardLocation, PasteSource};

use super::{Shared, Terminal, TerminalEvent};

/// The refusal of a paste while an earlier one still copies.
pub const STILL_COPYING: &str = "a paste is still copying";
/// The refusal of a paste whose terminal is gone or replaced before its copy answered.
pub const NOT_REALIZED: &str = "session not realized";
/// The refusal of an insert into a pane that holds its keys (another machine leads it) once the copy answered.
pub const COVERED: &str = "pane is covered while another Mac leads it; take the lead first (session lead)";

const URI_LIST: &str = "text/uri-list";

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

fn transfer(cx: &App) -> (PathBuf, Arc<dyn InputRunner>) {
    cx.try_global::<PasteTransfer>().map_or_else(
        || {
            let transfer = PasteTransfer::default();
            (transfer.staging_root, transfer.runner)
        },
        |transfer| (transfer.staging_root.clone(), Arc::clone(&transfer.runner)),
    )
}

/// What the clipboard `item` offers, with Linux's `uri_list` beside it.
#[must_use]
pub fn clipboard_offer(item: Option<&ClipboardItem>, uri_list: Option<&str>) -> PasteOffer {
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
    PasteOffer::new(urls, item.and_then(ClipboardItem::text), image)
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

/// The standard clipboard's offer: GPUI's item, and on Linux its `text/uri-list` beside it.
pub(super) fn read_clipboard(cx: &App) -> PasteOffer {
    let item = super::selection_clipboard::read(ClipboardLocation::Standard, cx);
    let uri_list = if cfg!(target_os = "linux") {
        super::selection_clipboard::read_mimes(ClipboardLocation::Standard, &[URI_LIST.to_owned()], cx)
            .ok()
            .and_then(|contents| contents.into_iter().next())
            .map(|content| String::from_utf8_lossy(&content.data).into_owned())
    } else {
        None
    };
    clipboard_offer(item.as_ref(), uri_list.as_deref())
}

/// The dialect of the paths the pane's program reads: its origin's for a remote pane, else this machine's.
fn dialect(shared: &Shared) -> PathDialect {
    shared
        .spec
        .remote_host
        .as_deref()
        .map_or_else(PathDialect::local, origin_dialect)
}

/// Pastes `offer` into the terminal (a `drop`, or a paste from the clipboard): at once when it needs no copy, else
/// once its copy answered.
pub(super) fn paste(shared: &Shared, offer: &PasteOffer, drop: bool, cx: &mut Context<Terminal>) {
    if shared.is_readonly() {
        return;
    }
    if shared.paste_copying.get() {
        cx.emit(TerminalEvent::Paste(PasteNotice::Failed(STILL_COPYING.to_owned())));
        return;
    }
    let host = shared.spec.remote_host.clone();
    match offer.route(host.is_some()) {
        PasteRoute::AsIs => {
            let Some(text) = offer.as_is_text(dialect(shared)) else {
                return;
            };
            // only the clipboard's own text may go as a Kitty paste event, which has the program read the clipboard
            let source = match offer.action() {
                Some(PasteAction::Text(_)) if !drop => PasteSource::Clipboard,
                _ => PasteSource::Text,
            };
            if let Some(error) = insert(shared, &text, source) {
                tracing::warn!(target: "ngterm::surface", key = shared.key, %error, "paste failed");
            }
        }
        PasteRoute::StageHere | PasteRoute::SendToOrigin => copy(shared, offer.clone(), host, cx),
    }
}

/// Inserts `text` as a confirmed paste, as upstream and the GTK build complete libghostty's unsafe-paste confirmation.
fn insert(shared: &Shared, text: &str, source: PasteSource) -> Option<String> {
    let pane = shared.pane()?;
    pane.paste(text, source, ClipboardLocation::Standard, true)
        .err()
        .map(|error| error.to_string())
}

/// Copies `offer` to where the pane's program runs (`host`, else here), then inserts the path text.
fn copy(shared: &Shared, offer: PasteOffer, host: Option<String>, cx: &mut Context<Terminal>) {
    let Some(pane) = shared.pane() else {
        cx.emit(TerminalEvent::Paste(PasteNotice::Failed(NOT_REALIZED.to_owned())));
        return;
    };
    shared.paste_copying.set(true);
    if let Some(host) = &host {
        cx.emit(TerminalEvent::Paste(PasteNotice::Copying { host: host.clone() }));
    }
    let (root, runner) = transfer(cx);
    let now = SystemTime::now();
    let seconds = now
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| i64::try_from(since.as_secs()).unwrap_or(i64::MAX));
    let name = PasteOffer::image_name(now, ngterm_core::local_time::offset_at(seconds));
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
    cx.spawn(async move |this, cx| {
        let copied = work.await;
        let _ = this.update(cx, |this, cx| {
            let shared = Rc::clone(this.shared());
            shared.paste_copying.set(false);
            let notice = match finish(&shared, &original, copied) {
                None => PasteNotice::Done,
                Some(reason) => PasteNotice::Failed(reason),
            };
            cx.emit(TerminalEvent::Paste(notice));
        });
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
    if shared.holds_keys() {
        return Some(COVERED.to_owned());
    }
    insert(shared, &text, PasteSource::Text)
}

#[cfg(test)]
#[path = "paste_tests.rs"]
pub(crate) mod tests;
