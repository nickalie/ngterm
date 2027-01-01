//! The order of the copies and the pastes of all pages. The pages share one clipboard, but each keeps only the order of
//! its own input ([`super::order`]).
//!
//! - A copy waits for the copies and the pastes of other pages that came before it, and a paste for the copies. A page
//!   that hangs holds them only for a short time.
//! - A paste brings the text of the last copy before it: what the consumer handed over, or what a page copied and the
//!   desktop did not have yet. No copy after the paste changes that.

use std::cell::{OnceCell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use super::page::Page;
use crate::spec::ViewId;

/// How long after an earlier use of the clipboard a copy still waits for it: less than a paste, which can wait for that
/// copy too.
const COPY_LIMIT: Duration = Duration::from_millis(500);
/// The same for a paste, which then gets the text that it has.
const PASTE_LIMIT: Duration = Duration::from_secs(1);

thread_local! {
    static USES: RefCell<Uses> = RefCell::default();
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

/// The earlier uses of the clipboard that a copy or a paste waits for.
#[derive(Debug, Default)]
pub(super) struct Turn {
    earlier: Vec<Rc<Use>>,
    limit: Duration,
    /// How many changes the pages had made when it came.
    changes: u64,
}

impl Turn {
    /// When the wait is over at the latest; `None` when it is over.
    fn ends(&self, now: Instant) -> Option<Instant> {
        self.earlier
            .iter()
            .filter(|earlier| earlier.answer.get().is_none())
            .map(|earlier| earlier.asked + self.limit)
            .filter(|end| *end > now)
            .max()
    }

    pub(super) fn has_come(&self) -> bool {
        self.ends(Instant::now()).is_none()
    }

    /// The text of the last of them that copied one since.
    pub(super) fn copied(&self) -> Option<&str> {
        self.earlier.iter().rev().find_map(|earlier| {
            let (change, text) = earlier.answer.get()?.as_ref()?;
            (*change > self.changes).then_some(&**text)
        })
    }

    /// Lets `page`, which holds what waits, go on when the time is over.
    pub(super) fn wake(&self, page: &Rc<Page>) {
        let Some(end) = self.ends(Instant::now()) else {
            return;
        };
        let page = Rc::downgrade(page);
        glib::MainContext::ref_thread_default().spawn_local(async move {
            while let Some(left) = end
                .checked_duration_since(Instant::now())
                .filter(|left| !left.is_zero())
            {
                // a timeout counts whole milliseconds
                glib::timeout_future(left + Duration::from_millis(1)).await;
            }
            if let Some(page) = page.upgrade() {
                page.release_held();
            }
        });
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
    last: Option<Rc<str>>,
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

    fn earlier(&self, limit: Duration, waits_for: impl Fn(&Use) -> bool) -> Turn {
        let earlier = self.pending.iter().filter(|earlier| waits_for(earlier));
        Turn {
            earlier: earlier.cloned().collect(),
            limit,
            changes: self.changes,
        }
    }

    fn copy(&mut self, view: ViewId) -> Turn {
        let turn = self.earlier(COPY_LIMIT, |earlier| earlier.view != view);
        self.ask(view, true);
        turn
    }

    fn hand_over(&self, text: String) -> HandedText {
        let newer = self.last.clone().filter(|_| self.on_the_way > 0);
        HandedText {
            text: newer.unwrap_or_else(|| text.into()),
            turn: self.earlier(PASTE_LIMIT, |earlier| earlier.copies && earlier.number > self.copied),
        }
    }

    fn changed(&mut self, text: &str) {
        self.changes += 1;
        self.on_the_way += 1;
        self.last = Some(text.into());
    }

    /// `view` answered its first use. The clipboard does not say which page changed it, but a page's change comes
    /// directly before its answer.
    fn answered(&mut self, view: ViewId) -> bool {
        let Some(index) = self.pending.iter().position(|earlier| earlier.view == view) else {
            return false;
        };
        let answered = self.pending.remove(index);
        let mut text = None;
        if answered.copies && self.changes > self.taken.max(answered.changes) {
            self.taken = self.changes;
            self.copied = self.copied.max(answered.number);
            text = self.last.clone().map(|text| (self.changes, text));
        }
        answered.answer.set(text).is_ok()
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

/// A page put `text` on the clipboard, which the consumer hears of.
pub(super) fn changed(text: &str) {
    USES.with_borrow_mut(|uses| uses.changed(text));
}

/// The consumer put a text of [`changed`] on the desktop's clipboard.
pub(super) fn on_the_desktop() {
    USES.with_borrow_mut(|uses| uses.on_the_way = uses.on_the_way.saturating_sub(1));
}

/// Page `view` answered its first copy or paste.
pub(super) fn answered(view: ViewId) {
    USES.with_borrow_mut(|uses| uses.answered(view));
    release();
}

/// Page `view` answers no more: it or its web process is gone.
pub(super) fn ended(view: ViewId) {
    USES.with_borrow_mut(|uses| while uses.answered(view) {});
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
