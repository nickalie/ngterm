//! The order of the copies and the pastes of all pages. The pages share one clipboard, but each keeps only the order of
//! its own input ([`super::order`]).
//!
//! - A copy waits for the copies of other pages before it, and a paste for all copies before it, but only for those
//!   newer than the last one that is made. A page that hangs holds them only for a short time.
//! - A copy that comes later than that does not replace a newer one: the consumer gets the newer one again.
//! - A paste brings the text of the last copy before it: what the consumer handed over, or what a page copied and the
//!   desktop did not have yet. That text stays on the clipboard until the page answered the paste.

use std::cell::{OnceCell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use crate::event::Event;
use crate::spec::ViewId;

/// How long after an earlier copy a copy still waits for it: less than a paste, which can wait for both.
const COPY_LIMIT: Duration = Duration::from_millis(500);
/// The same for a paste, which then gets the text that it has.
const PASTE_LIMIT: Duration = Duration::from_secs(1);

thread_local! {
    static USES: RefCell<Uses> = RefCell::default();
}

/// What a page put on the clipboard.
#[derive(Debug, Clone)]
pub(super) struct Content {
    pub(super) text: Rc<str>,
    pub(super) html: Option<Rc<str>>,
}

impl Content {
    fn report(&self) {
        if let Some(events) = super::with(|engine| engine.events.clone()) {
            let (text, html) = (self.text.to_string(), self.html.as_deref().map(str::to_owned));
            super::send(&events, Event::Clipboard { text, html });
        }
    }
}

/// A copy or a paste that the user asked a page for.
#[derive(Debug)]
struct Use {
    number: u64,
    view: ViewId,
    copies: bool,
    asked: Instant,
    /// How many changes the pages had made by then.
    changes: u64,
    /// Set when the page answered: what it copied, and the number of that change.
    answer: OnceCell<Option<(u64, Rc<str>)>>,
}

/// The earlier copies that a copy or a paste waits for.
#[derive(Debug, Default)]
pub(super) struct Turn {
    earlier: Vec<Rc<Use>>,
    limit: Duration,
    /// How many changes the pages had made when it came.
    changes: u64,
}

impl Turn {
    /// When the wait is over at the latest; `None` when it is over.
    pub(super) fn ends(&self, now: Instant) -> Option<Instant> {
        self.earlier
            .iter()
            .rev()
            .take_while(|earlier| !matches!(earlier.answer.get(), Some(Some(_))))
            .filter(|earlier| earlier.answer.get().is_none())
            .map(|earlier| earlier.asked + self.limit)
            .filter(|end| *end > now)
            .max()
    }

    pub(super) fn has_come(&self) -> bool {
        self.ends(Instant::now()).is_none()
    }

    /// The text of the last of them that copied one, if that was since.
    pub(super) fn copied(&self) -> Option<&Rc<str>> {
        let mut made = self
            .earlier
            .iter()
            .rev()
            .filter_map(|earlier| earlier.answer.get()?.as_ref());
        made.next()
            .filter(|(change, _)| *change > self.changes)
            .map(|(_, text)| text)
    }
}

/// The text for one paste. It goes on the clipboard only with that paste, which can wait behind earlier input that
/// reads or changes the clipboard itself.
#[derive(Debug)]
pub(super) struct HandedText {
    pub(super) text: Rc<str>,
    /// The copies before the paste that the pages did not answer: what they copy replaces the text.
    pub(super) turn: Turn,
}

#[derive(Default)]
struct Uses {
    /// Those that the pages did not answer, in the order the user made them.
    pending: Vec<Rc<Use>>,
    asked: u64,
    /// The number of the last copy that gave a text.
    copied: u64,
    /// How many texts the pages put on the clipboard, and up to which of them an answered copy took them.
    changes: u64,
    taken: u64,
    /// How many of them are not on the desktop's clipboard yet, as far as the consumer said.
    on_the_way: u64,
    /// The last of them, and the one before it.
    last: Option<Content>,
    before: Option<Content>,
    /// The texts of the pastes that their pages have and did not answer, the last one put on the clipboard at the end.
    pasting: Vec<(ViewId, Rc<str>)>,
}

impl Uses {
    fn ask(&mut self, view: ViewId, copies: bool) {
        self.asked += 1;
        self.pending.push(Rc::new(Use {
            number: self.asked,
            view,
            copies,
            asked: Instant::now(),
            changes: self.changes,
            answer: OnceCell::new(),
        }));
    }

    fn turn(&self, limit: Duration, waits_for: impl Fn(&Use) -> bool) -> Turn {
        let newer = |earlier: &&Rc<Use>| earlier.copies && earlier.number > self.copied && waits_for(earlier);
        Turn {
            earlier: self.pending.iter().filter(newer).cloned().collect(),
            limit,
            changes: self.changes,
        }
    }

    fn copy(&mut self, view: ViewId) -> Turn {
        let turn = self.turn(COPY_LIMIT, |earlier| earlier.view != view);
        self.ask(view, true);
        turn
    }

    fn hand_over(&self, text: String) -> HandedText {
        let newer = self.last.as_ref().filter(|_| self.on_the_way > 0);
        HandedText {
            text: newer.map_or_else(|| text.into(), |newer| Rc::clone(&newer.text)),
            turn: self.turn(PASTE_LIMIT, |_| true),
        }
    }

    fn changed(&mut self, content: Content) {
        self.changes += 1;
        self.on_the_way += 1;
        self.before = self.last.replace(content);
    }

    /// `view` answered its first use. The clipboard does not say which page changed it, but a page's change comes
    /// directly before its answer. Returns whether that was a copy older than one that is made.
    fn answered(&mut self, view: ViewId) -> bool {
        let Some(index) = self.pending.iter().position(|earlier| earlier.view == view) else {
            return false;
        };
        let answered = self.pending.remove(index);
        let mut text = None;
        let mut late = false;
        if !answered.copies {
            self.pasting.retain(|(page, _)| *page != view);
        } else if self.changes > self.taken.max(answered.changes) {
            self.taken = self.changes;
            late = answered.number < self.copied;
            self.copied = self.copied.max(answered.number);
            text = self.last.as_ref().map(|last| (self.changes, Rc::clone(&last.text)));
        }
        let _ = answered.answer.set(text);
        late
    }

    /// Takes the last change back, which a late copy made: what the clipboard had before it, as a change of its own.
    fn take_back(&mut self) -> Option<Content> {
        let before = self.before.clone()?;
        self.changed(before.clone());
        self.taken = self.changes;
        Some(before)
    }
}

/// The user asks page `view` for a copy.
pub(super) fn copy(view: ViewId) -> Turn {
    USES.with_borrow_mut(|uses| uses.copy(view))
}

/// The user asks page `view` for a paste.
pub(super) fn paste(view: ViewId) {
    USES.with_borrow_mut(|uses| uses.ask(view, false));
}

/// The desktop's `text`, for the paste that comes next.
pub(super) fn hand_over(text: String) -> HandedText {
    USES.with_borrow(|uses| uses.hand_over(text))
}

/// The primary selection's `text`, for the paste that comes next: no copy of a page replaces it.
pub(super) fn hand_over_primary(text: String) -> HandedText {
    HandedText {
        text: text.into(),
        turn: Turn::default(),
    }
}

/// Page `view` gets a paste of `text`, which goes on the clipboard now.
pub(super) fn pasting(view: ViewId, text: &Rc<str>) {
    USES.with_borrow_mut(|uses| uses.pasting.push((view, Rc::clone(text))));
}

/// The text that the clipboard must have for a paste that its page did not answer.
pub(super) fn text_of_the_paste() -> Option<Rc<str>> {
    USES.with_borrow(|uses| uses.pasting.last().map(|(_, text)| Rc::clone(text)))
}

/// A page put `content` on the clipboard: the consumer hears of it.
pub(super) fn changed(content: Content) {
    content.report();
    USES.with_borrow_mut(|uses| uses.changed(content));
}

/// The consumer put a text of [`changed`] on the desktop's clipboard.
pub(super) fn on_the_desktop() {
    USES.with_borrow_mut(|uses| uses.on_the_way = uses.on_the_way.saturating_sub(1));
}

/// Page `view` answered its first copy or paste.
pub(super) fn answered(view: ViewId) {
    let newer = USES.with_borrow_mut(|uses| uses.answered(view).then(|| uses.take_back()).flatten());
    if let Some(newer) = newer {
        newer.report();
    }
    release();
}

/// Page `view` answers no more: it or its web process is gone. This takes no change back, as the last one can be of a
/// script of another page.
pub(super) fn ended(view: ViewId) {
    USES.with_borrow_mut(|uses| {
        while uses.pending.iter().any(|earlier| earlier.view == view) {
            uses.answered(view);
        }
    });
    release();
}

/// Lets each page go on with what waited for its turn.
fn release() {
    let pages = super::with(|engine| engine.pages.values().cloned().collect::<Vec<_>>()).unwrap_or_default();
    for page in pages {
        page.release_held();
    }
}

#[cfg(test)]
#[path = "copies_tests.rs"]
mod tests;
