//! A text page's documents and its traffic with its renderer: upstream's `TextPageBridge` for a page whose value
//! ([`HtmlOverlay`]) is beside it. It holds no timer and reads nothing itself: what it wants done comes back as
//! [`Want`]s, in order.

use std::cell::RefCell;
use std::collections::BTreeSet;

use ngterm_core::html::log_follower::{DocumentStart, LogFollower, LogRead, LogSink, ReadResult, Reader, Update};
use ngterm_core::html::text_bridge::{
    self, FOCUS_SEARCH, Message, Place, following_call, restore_search_call, search_call, search_state, wrap_call,
};
use ngterm_core::html::text_page::{self, Caret, PageState, TextLogReport};
use ngterm_core::html::{HtmlOverlay, HtmlSource, ReplicaContent, renderer};

/// What a text page wants done.
pub(crate) enum Want {
    /// Run this in the renderer; its answer is not wanted.
    Run(String),
    /// Ask the renderer where it is scrolled, for [`TextPage::placed`].
    AskPlace(Build),
    Show(String),
    /// Read the page's whole text, for [`TextPage::read`].
    ReadText(Build),
    /// Run this read off the actor, for [`TextPage::log_read`].
    ReadLog(LogRead),
    Fail(String),
}

/// One document build.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Build {
    load: u64,
    fresh: bool,
    place: Option<Place>,
}

#[expect(clippy::struct_excessive_bools, reason = "each is a fact of its own")]
pub(crate) struct TextPage {
    path: String,
    line: Option<i64>,
    /// A log page's follower, which builds its documents.
    follower: Option<LogFollower>,
    /// The text shown, so that a new theme needs no read.
    text: Option<String>,
    load: u64,
    pending: bool,
    /// From a build until the renderer's own ready report: the page it replaces can still report until then.
    replacing: bool,
    change: usize,
    /// The search revisions that the page's own field made.
    typed: BTreeSet<u64>,
    /// What the page shows: last built with, pushed, or set by the page itself.
    search: u64,
    wrap: bool,
    expand: bool,
    restore: Option<Caret>,
}

/// What a follower tells its page, kept until its call returns.
#[derive(Default)]
struct Heard {
    start: DocumentStart,
    told: RefCell<Vec<Told>>,
}

enum Told {
    Report(TextLogReport),
    Following(bool),
    Want(Want),
}

impl Heard {
    fn tell(&self, told: Told) {
        self.told.borrow_mut().push(told);
    }
}

impl LogSink for Heard {
    fn in_slot(&self) -> bool {
        true
    }

    fn report(&self, report: TextLogReport) {
        self.tell(Told::Report(report));
    }

    fn following(&self, following: bool) {
        self.tell(Told::Following(following));
    }

    fn start(&self) -> DocumentStart {
        self.start.clone()
    }

    fn load(&self, html: String) {
        self.tell(Told::Want(Want::Show(html)));
    }

    fn update(&self, update: &Update) {
        self.tell(Told::Want(Want::Run(text_bridge::update_call(update))));
    }

    fn set_following(&self, following: bool) {
        self.tell(Told::Want(Want::Run(following_call(following))));
    }
}

impl TextPage {
    /// The text page of `overlay`, a log's end read with `reader`; `None` for any other page.
    pub(crate) fn new(overlay: &HtmlOverlay, reader: Reader) -> Option<Self> {
        let HtmlSource::Replica {
            path,
            content: ReplicaContent::Text { line },
        } = &overlay.source
        else {
            return None;
        };
        let follower = overlay.text_log.map(|log| {
            let following = overlay.log_state.map_or(log.follow, |state| state.following);
            LogFollower::new(path.clone(), log, following, renderer::text_style()).with_reader(reader)
        });
        Some(Self {
            path: path.clone(),
            line: *line,
            follower,
            text: None,
            load: 0,
            pending: false,
            replacing: false,
            change: 0,
            typed: BTreeSet::new(),
            search: overlay.search_revision,
            wrap: overlay.text_wrap,
            expand: overlay.text_expand,
            restore: None,
        })
    }

    pub(crate) fn path(&self) -> &str {
        &self.path
    }

    /// Whether nothing may be pushed to the renderer now.
    pub(crate) fn pending(&self) -> bool {
        self.follower
            .as_ref()
            .map_or(self.pending, LogFollower::document_pending)
    }

    /// Builds the page's document: from a `fresh` read, else from what it shows. `up` is whether a renderer runs that
    /// can say where it is scrolled.
    pub(crate) fn load_document(&mut self, overlay: &mut HtmlOverlay, fresh: bool, up: bool) -> Vec<Want> {
        self.restore = None;
        let load = if let Some(follower) = &mut self.follower {
            follower.hold_document()
        } else {
            self.load += 1;
            self.pending = true;
            self.replacing = true;
            if fresh {
                overlay.set_text_changes_report(None);
                overlay.set_text_files_report(None);
            }
            self.load
        };
        let build = Build {
            load,
            fresh,
            place: None,
        };
        if up {
            return vec![Want::AskPlace(build)];
        }
        self.placed(overlay, build, None)
    }

    /// Goes on with `build` once the renderer said where it was scrolled, or did not.
    pub(crate) fn placed(&mut self, overlay: &mut HtmlOverlay, build: Build, place: Option<Place>) -> Vec<Want> {
        if self.follower.is_some() {
            self.restore = place.and_then(|place| place.search);
            return self.follow(overlay, |follower, sink| {
                follower.continue_document(build.load, build.fresh, sink)
            });
        }
        if build.load != self.load {
            return Vec::new();
        }
        let mut place = place;
        if let Some(place) = place.as_mut().filter(|_| build.fresh) {
            (place.entered, place.file) = (false, 0);
        }
        let build = Build { place, ..build };
        if build.fresh || self.text.is_none() {
            return vec![Want::ReadText(build)];
        }
        self.show(overlay, build)
    }

    /// Goes on with `build` once its text came.
    pub(crate) fn read(&mut self, overlay: &HtmlOverlay, build: Build, text: Result<String, String>) -> Vec<Want> {
        if build.load != self.load {
            return Vec::new();
        }
        match text {
            Ok(text) => {
                self.text = Some(text);
                self.change = 0;
                self.show(overlay, build)
            }
            Err(reason) => vec![Want::Fail(reason)],
        }
    }

    fn show(&mut self, overlay: &HtmlOverlay, build: Build) -> Vec<Want> {
        let Some(text) = self.text.as_deref() else {
            return Vec::new();
        };
        let place = build.place;
        let search = search_state(overlay);
        // a scroll offset belongs to the old layout, so a new layout opens at the line that was shown
        let top = place
            .filter(|_| overlay.text_expand != self.expand)
            .map(|place| place.line);
        self.expand = overlay.text_expand;
        self.wrap = overlay.text_wrap;
        self.search = search.revision;
        self.restore = place.and_then(|place| place.search);
        let state = PageState {
            anchor: place.map(|place| place.top),
            load: Some(build.load),
            search: Some(&search),
            change: Some(self.change),
            entered: place.is_some_and(|place| place.entered),
            file: place.map(|place| place.file),
            wrap: self.wrap,
            expand: self.expand,
            top,
            caret: self.restore,
            ..PageState::default()
        };
        let language = text_page::language(&self.path);
        vec![Want::Show(text_page::html(
            text,
            language,
            self.line,
            &renderer::text_style(),
            &state,
        ))]
    }

    /// Brings the page in line with `overlay` after something changed it.
    pub(crate) fn apply(&mut self, overlay: &mut HtmlOverlay, on_screen: bool, up: bool) -> Vec<Want> {
        let mut wants = self.apply_following(overlay, on_screen);
        if self.pending() {
            return wants;
        }
        if overlay.text_wrap != self.wrap {
            self.wrap = overlay.text_wrap;
            wants.push(Want::Run(wrap_call(self.wrap)));
        }
        self.push_search(overlay, &mut wants);
        if self.follower.is_none() && overlay.text_expand != self.expand {
            wants.extend(self.load_document(overlay, false, up));
        }
        wants
    }

    fn apply_following(&mut self, overlay: &mut HtmlOverlay, on_screen: bool) -> Vec<Want> {
        let following = overlay.log_state.is_some_and(|state| state.following);
        self.follow(overlay, |follower, sink| {
            follower.set_on_screen(on_screen);
            follower.set_following(following, sink);
            None
        })
    }

    fn push_search(&mut self, overlay: &HtmlOverlay, wants: &mut Vec<Want>) {
        let search = search_state(overlay);
        if search.revision == self.search {
            return;
        }
        self.search = search.revision;
        let own = self.typed.contains(&search.revision);
        self.typed.retain(|revision| *revision > search.revision);
        wants.push(Want::Run(search_call(&search, own)));
    }

    /// Takes one report of the renderer.
    pub(crate) fn message(&mut self, overlay: &mut HtmlOverlay, body: &str) -> Vec<Want> {
        match Message::parse(body) {
            Some(Message::Ready { load: Some(load) }) => return self.ready(overlay, load),
            Some(Message::Ready { load: None }) => self.replacing = false,
            Some(Message::Following { following, top }) => {
                return self.follow(overlay, |follower, sink| {
                    follower.scrolled(following, top, sink);
                    None
                });
            }
            Some(Message::Search(query)) => {
                if let Some(revision) = overlay.set_text_search(&query) {
                    self.typed.insert(revision);
                }
            }
            Some(Message::Report { revision, query, count }) => {
                overlay.set_text_search_report(revision, &query, count);
            }
            Some(Message::Changes(changes)) => {
                self.change = changes.current;
                overlay.set_text_changes_report(Some(changes));
            }
            Some(Message::Files(files)) if !self.replacing => overlay.set_text_files_report(Some(files)),
            Some(Message::Wrap(wrap)) => {
                self.wrap = wrap;
                overlay.set_text_wrap(wrap);
            }
            Some(Message::Expand(expand)) => {
                overlay.set_text_expand(expand);
            }
            Some(Message::Files(_) | Message::FileList(_)) | None => {}
        }
        Vec::new()
    }

    /// The document built as `load` takes updates now.
    fn ready(&mut self, overlay: &mut HtmlOverlay, load: u64) -> Vec<Want> {
        let before = self.pending();
        let mut wants = self.follow(overlay, |follower, sink| {
            follower.renderer_ready(load, sink);
            None
        });
        if self.follower.is_none() && load == self.load {
            self.pending = false;
        }
        if before && !self.pending() {
            let moved = search_state(overlay).revision != self.search;
            self.push_search(overlay, &mut wants);
            if let Some(selection) = self.restore.take().filter(|_| moved) {
                wants.push(Want::Run(restore_search_call(selection)));
            }
        }
        wants
    }

    /// Whether a log page must be ticked now, and how often.
    pub(crate) fn ticks(&self) -> Option<std::time::Duration> {
        let follower = self.follower.as_ref()?;
        follower.wants_ticks().then(|| follower.interval())
    }

    /// The read of one look at the log's file; `None` while its document is built.
    pub(crate) fn tick(&mut self) -> Option<LogRead> {
        self.follower.as_mut()?.tick(&Heard::default())
    }

    pub(crate) fn log_read(&mut self, overlay: &mut HtmlOverlay, read: &LogRead, result: ReadResult) -> Vec<Want> {
        self.follow(overlay, |follower, sink| {
            follower.finish(read, result, sink);
            None
        })
    }

    /// Runs `call` on the follower of a log page and takes what it told.
    fn follow(
        &mut self,
        overlay: &mut HtmlOverlay,
        call: impl FnOnce(&mut LogFollower, &dyn LogSink) -> Option<LogRead>,
    ) -> Vec<Want> {
        let Some(follower) = &mut self.follower else {
            return Vec::new();
        };
        let heard = Heard {
            start: DocumentStart {
                search: search_state(overlay),
                wrap: overlay.text_wrap,
                caret: self.restore,
            },
            told: RefCell::default(),
        };
        let read = call(follower, &heard);
        let mut wants = Vec::new();
        for told in heard.told.into_inner() {
            match told {
                Told::Report(report) => overlay.set_text_log_report(report),
                Told::Following(following) => {
                    overlay.set_text_log_following(following);
                }
                Told::Want(want) => {
                    if matches!(want, Want::Show(_)) {
                        self.search = overlay.search_revision;
                        self.wrap = overlay.text_wrap;
                    }
                    wants.push(want);
                }
            }
        }
        wants.extend(read.map(Want::ReadLog));
        wants
    }

    /// Opens the renderer's own search field.
    pub(crate) fn focus_search(&self) -> Option<Want> {
        (!self.pending()).then(|| Want::Run(FOCUS_SEARCH.to_owned()))
    }
}
