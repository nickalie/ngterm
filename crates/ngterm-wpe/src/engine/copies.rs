//! A paste in one page comes after the copies that the user asked the other pages for before it: all pages share the
//! clipboard, but each keeps only the order of its own input ([`super::order`]).

use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use super::page::Page;
use crate::spec::ViewId;

/// How long after a copy a paste still waits for it. A page that hangs must not hold the pastes into the others, and
/// what another program copied by then is newer. Such a paste gets the desktop's text.
const COPY_LIMIT: Duration = Duration::from_secs(1);

/// The copies of other pages that a paste waits for.
pub(super) struct Copies {
    pending: Vec<(Weak<Page>, u64)>,
    until: Instant,
}

impl Copies {
    /// The copies that the pages other than `view` still have to make; `None` when a paste into `view` may go.
    pub(super) fn before_a_paste_into(view: ViewId) -> Option<Self> {
        let pages = super::with(|engine| engine.pages.values().cloned().collect::<Vec<_>>())?;
        let now = Instant::now();
        let mut until = now;
        let mut pending = Vec::new();
        for page in pages.iter().filter(|page| page.id != view) {
            if let Some((number, asked)) = page.pending_copy()
                && asked + COPY_LIMIT > now
            {
                until = until.max(asked + COPY_LIMIT);
                pending.push((Rc::downgrade(page), number));
            }
        }
        (!pending.is_empty()).then_some(Self { pending, until })
    }

    pub(super) fn are_made(&self) -> bool {
        Instant::now() >= self.until
            || self
                .pending
                .iter()
                .all(|(page, number)| page.upgrade().is_none_or(|page| page.has_copied(*number)))
    }

    /// Lets `page`, which holds the paste, go on when the wait is over.
    pub(super) fn end_wait_of(&self, page: &Rc<Page>) {
        let page = Rc::downgrade(page);
        let until = self.until;
        glib::MainContext::ref_thread_default().spawn_local(async move {
            while let Some(left) = until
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

/// A page made a copy or went away: the pastes that waited for it go.
pub(super) fn changed() {
    let pages = super::with(|engine| engine.pages.values().cloned().collect::<Vec<_>>()).unwrap_or_default();
    for page in pages {
        page.release_held();
    }
}
