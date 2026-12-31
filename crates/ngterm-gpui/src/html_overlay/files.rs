//! Drops and pastes of files on a page opened with `--accept-files` (upstream's `HtmlOverlayFileDrop.swift`), for every
//! engine: the page gets the files' paths where its bridge runs, never their contents. A page shown for another machine
//! gets paths there, as its files go to the origin's `paste receive` first, under the rules of a terminal's paste; any
//! other page gets this machine's paths, and a dragged or pasted image is staged here.
//!
//! The page keeps one request pending ([`ngterm_core::html::bridge::files_wait_script`]) and the files are its answer.
//! A drop or paste answers only the wait that admitted it: a new document or a new wait drops a copy in flight.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, OnceLock};

use gpui_kit::App;
use ngterm_core::html::bridge::DOCUMENT_CHANGED;
use ngterm_core::html::{HtmlOverlay, HtmlSource};
use ngterm_core::paste_transfer::send::{InputRunner, send_paths};
use ngterm_core::paste_transfer::staging::PasteStaging;
use ngterm_core::paste_transfer::{PasteNotice, PasteOffer};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::state::{AppState, Poster, post};
use crate::terminal::paste;

/// The refusal while the page waits for nothing, or an earlier drop or paste still copies.
pub(super) const NOT_READY: &str = "the page isn't ready to receive files";
const CLOSED: &str = "page closed";
const NO_ORIGIN: &str = "the origin cannot be reached for this paste";

/// How the files came; a drop names its point in the page, in CSS pixels from the top left.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Gesture {
    Drop { x: f64, y: f64 },
    Paste,
}

impl Gesture {
    /// A drop at `x`, `y` of the page's area, in logical pixels, on a page shown at `zoom`.
    pub(super) fn drop_at(x: f64, y: f64, zoom: f64) -> Self {
        Self::Drop {
            x: x / zoom,
            y: y / zoom,
        }
    }

    /// The `detail` of the page's `ngterm:files` event.
    fn detail(self, paths: &[String]) -> Value {
        match self {
            Self::Drop { x, y } => json!({"paths": paths, "kind": "drop", "x": x, "y": y}),
            Self::Paste => json!({"paths": paths, "kind": "paste"}),
        }
    }
}

struct State<T> {
    wait: Option<T>,
    /// Moves on whenever a wait ends or is replaced, so a copy answers only the wait that admitted it.
    generation: u64,
    busy: bool,
    closed: bool,
}

/// One page's wait for files, `T` naming the pending request to its engine.
pub(super) struct Files<T> {
    accepts: bool,
    state: RefCell<State<T>>,
}

impl<T> Files<T> {
    pub(super) fn new(overlay: &HtmlOverlay) -> Self {
        Self {
            accepts: overlay.flags.accept_files && overlay.flags.javascript && overlay.bridged(),
            state: RefCell::new(State {
                wait: None,
                generation: 0,
                busy: false,
                closed: false,
            }),
        }
    }

    /// Whether the page was opened to take files.
    pub(super) const fn accepts(&self) -> bool {
        self.accepts
    }

    /// The page waits with `wait`; the wait to reject, and why: the one it replaces, or itself on a closed page.
    pub(super) fn arm(&self, wait: T) -> Option<(T, &'static str)> {
        if !self.accepts || self.state.borrow().closed {
            return Some((wait, CLOSED));
        }
        let previous = self.retire();
        self.state.borrow_mut().wait = Some(wait);
        previous
    }

    /// The page shows another document, or its process ended: the wait to reject.
    pub(super) fn document_changed(&self) -> Option<(T, &'static str)> {
        self.retire()
    }

    /// The page closed: the wait to reject.
    pub(super) fn close(&self) -> Option<(T, &'static str)> {
        let last = self.retire().map(|(wait, _)| (wait, CLOSED));
        self.state.borrow_mut().closed = true;
        last
    }

    fn retire(&self) -> Option<(T, &'static str)> {
        let mut state = self.state.borrow_mut();
        state.generation += 1;
        state.busy = false;
        state.wait.take().map(|wait| (wait, DOCUMENT_CHANGED))
    }

    /// Starts a copy, if the page waits and none runs; the generation that admitted it.
    fn begin(&self) -> Option<u64> {
        let mut state = self.state.borrow_mut();
        if state.wait.is_none() || state.busy || state.closed {
            return None;
        }
        state.busy = true;
        Some(state.generation)
    }

    /// Ends the copy `generation` admitted; whether its wait still stands.
    fn end(&self, generation: u64) -> bool {
        let mut state = self.state.borrow_mut();
        let stands = state.generation == generation;
        if stands {
            state.busy = false;
        }
        stands
    }

    fn take_wait(&self) -> Option<T> {
        self.state.borrow_mut().wait.take()
    }
}

/// What [`take`] asks of an engine's page.
pub(super) trait FilePage: 'static {
    type Wait;
    fn files(&self) -> &Files<Self::Wait>;
    fn overlay(&self) -> HtmlOverlay;
    fn origin_host(&self) -> Option<String>;
    fn poster(&self) -> &Poster;
    fn answer_wait(&self, wait: Self::Wait, answer: Result<Value, String>);
    /// Takes the page's bridge requests that have no answer yet.
    fn take_requests(&self) -> Vec<Self::Wait>;
}

/// The document of `page` is gone, or its process ended: what waits for it ends too.
pub(super) fn document_ended<P: FilePage>(page: &P) {
    reject(page, page.files().document_changed());
    reject_requests(page, DOCUMENT_CHANGED);
}

/// `page` closed: what waits for it ends too.
pub(super) fn closed<P: FilePage>(page: &P) {
    reject(page, page.files().close());
    reject_requests(page, CLOSED);
}

fn reject_requests<P: FilePage>(page: &P, reason: &str) {
    for request in page.take_requests() {
        page.answer_wait(request, Err(reason.to_owned()));
    }
}

/// Rejects the wait `retired`, if there is one.
pub(super) fn reject<P: FilePage>(page: &P, retired: Option<(P::Wait, &'static str)>) {
    if let Some((wait, reason)) = retired {
        page.answer_wait(wait, Err(reason.to_owned()));
    }
}

/// Hands `offer` to `page`; whether the page takes such an offer, so that nothing else may. Its paths reach the page
/// once a copy it needs ended; the row's panel shows the copy and why a page got nothing.
pub(super) fn take<P: FilePage>(page: &Rc<P>, offer: PasteOffer, gesture: Gesture, cx: &mut App) -> bool {
    if !page.files().accepts() || !offer.holds_files() {
        return false;
    }
    let overlay = page.overlay();
    let notices = Notices::new(page.poster(), overlay.id);
    let Some(generation) = page.files().begin() else {
        notices.show(PasteNotice::Failed(NOT_READY.to_owned()));
        return true;
    };
    let place = if matches!(overlay.source, HtmlSource::Replica { .. }) {
        Place::Origin(page.origin_host())
    } else {
        Place::Here
    };
    if let Place::Origin(Some(host)) = &place {
        notices.show(PasteNotice::Copying { host: host.clone() });
    }
    let (root, runner) = paste::transfer(cx);
    let name = paste::image_name_now();
    let copied = cx
        .background_executor()
        .spawn(async move { place.copy(&offer, root, runner.as_ref(), &name) });
    let page = Rc::downgrade(page);
    cx.spawn(async move |_| {
        let copied = copied.await;
        let standing = page.upgrade().filter(|page| page.files().end(generation));
        let (Some(page), copied) = (standing, copied) else {
            notices.show(PasteNotice::Done);
            return;
        };
        match copied {
            Ok(paths) => {
                if let Some(wait) = page.files().take_wait() {
                    page.answer_wait(wait, Ok(gesture.detail(&paths)));
                }
                notices.show(PasteNotice::Done);
            }
            Err(reason) => notices.show(PasteNotice::Failed(reason)),
        }
    })
    .detach();
    true
}

/// Where a page's bridge runs.
enum Place {
    Here,
    /// The machine the page's session runs on, `None` when it is not known.
    Origin(Option<String>),
}

impl Place {
    /// The paths of `offer`'s files here, unescaped, once they are here. Blocks.
    fn copy(
        self,
        offer: &PasteOffer,
        staging: PathBuf,
        runner: &dyn InputRunner,
        image_name: &str,
    ) -> Result<Vec<String>, String> {
        match self {
            Self::Origin(None) => Err(NO_ORIGIN.to_owned()),
            Self::Origin(Some(host)) => send_paths(runner, &host, offer, image_name),
            Self::Here => {
                let files = offer.files();
                if files.is_empty() {
                    return PasteStaging::new(staging)
                        .stage_image(offer.image().unwrap_or_default(), image_name)
                        .map(|path| vec![path])
                        .map_err(|error| error.to_string());
                }
                Ok(files.iter().map(|path| path.to_string_lossy().into_owned()).collect())
            }
        }
    }
}

/// The row's panel of one drop or paste. It remembers the row, as the page may close during the copy.
struct Notices {
    poster: Poster,
    page: Uuid,
    copy: u64,
    row: Arc<OnceLock<Uuid>>,
}

impl Notices {
    fn new(poster: &Poster, page: Uuid) -> Self {
        Self {
            poster: poster.clone(),
            page,
            copy: paste::next_copy(),
            row: Arc::default(),
        }
    }

    fn show(&self, notice: PasteNotice) {
        let (page, copy, row) = (self.page, self.copy, Arc::clone(&self.row));
        post(&self.poster, move |state: &mut AppState| {
            let session = row
                .get()
                .copied()
                .or_else(|| state.core.html_overlay_slot(page).map(|slot| slot.session));
            let Some(session) = session else { return };
            let _ = row.set(session);
            if state.core.paste_notice(session, copy, &notice) {
                state.settle();
            }
        });
    }
}

#[cfg(test)]
#[path = "files_tests.rs"]
mod tests;
