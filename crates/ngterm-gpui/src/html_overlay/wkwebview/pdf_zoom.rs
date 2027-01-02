//! The zoom of a PDF page. `WebKit`'s viewer (`UnifiedPDFPlugin`) reads `pageZoom` as the scale of the document, where 1
//! is its size on paper, and opens a document at a scale of its own, mostly larger. Thus the scale to set is the one of
//! that first view times the zoom of the app.
//!
//! - Nothing reports a change of the scale, so the page looks at it in turns ([`PdfZoom::look`]). The viewer chooses
//!   its scale a moment after the end of the load, or after a password opens the file. It does this in the first
//!   [`PATIENCE`] turns, and no scale after them is the viewer's.
//! - After a resize the viewer keeps the size of the document, and `pageZoom` starts to mean another scale
//!   ([`File::scale`]). The document then gets the scale of a load at the new size, when the web view is laid out at it.
//! - A scale that neither the app nor the viewer chose is the user's (a pinch, the viewer's menu). It stays until the
//!   zoom of the app changes.

/// A size in points.
pub(super) type Size = (f64, f64);

/// The margins that the viewer adds around the document and between two pages.
const MARGIN: Size = (16.0, 18.0);
const GAP: f64 = 16.0;
/// The turns in which the viewer chooses its scale: the one computed for the file. Without that one, the scale after
/// them is the first view's.
const PATIENCE: u8 = 10;

/// What the viewer chooses its scale from, in the file a load shows.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum File {
    Read {
        /// The width of the first page.
        first: f64,
        /// The width of the widest page over the height of all pages, with the margins.
        aspect: f64,
    },
    /// The sizes of its pages are not known, as behind a password.
    Unreadable,
}

impl File {
    /// The file with these pages, turned as they show.
    pub(super) fn of(pages: &[Size]) -> Self {
        let Some(&(first, _)) = pages.first().filter(|page| page.0 > 0.0) else {
            return Self::Unreadable;
        };
        let widest = pages.iter().fold(0.0, |widest: f64, page| widest.max(page.0));
        let height = pages.iter().map(|page| page.1 + GAP).sum::<f64>() - GAP;
        Self::Read {
            first,
            aspect: (widest + 2.0 * MARGIN.0) / (height + 2.0 * MARGIN.1),
        }
    }

    /// The `pageZoom` of a first view in `view`, times the width of `view`. The document is as wide as the view, but
    /// not larger than on paper unless all of it still shows. `pageZoom` is the scale over the one that a document on
    /// paper has in the view.
    fn scale(self, view: View) -> Option<f64> {
        let Self::Read { first, aspect } = self else {
            return None;
        };
        let (width, height) = view.size;
        let paper = first * view.points_per_inch / 72.0;
        Some(width.min(paper.max(height * aspect)) * (width / paper).max(1.0))
    }
}

/// The web view's place.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct View {
    pub size: Size,
    /// The points on an inch of its screen.
    pub points_per_inch: f64,
}

/// How the web view is laid out: its size, and whether the viewer asks for the password of the file.
#[derive(Debug, Clone, Copy, PartialEq, serde::Deserialize)]
pub(super) struct Page(pub Size, pub bool);

/// What the page does next.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Step {
    Nothing,
    /// Set this `pageZoom`.
    Set(f64),
    /// Ask the web view for the size it is laid out at, for [`PdfZoom::answered`] with this number. The answer comes
    /// after the effect of each earlier [`Step::Set`], which `pageZoom` alone does not tell.
    Ask(u64),
}

/// The view a load started with.
#[derive(Debug, Clone, Copy)]
struct FirstView {
    page_zoom: f64,
    view: View,
}

#[derive(Debug)]
pub(super) struct PdfZoom {
    /// The app's.
    zoom: f64,
    /// The file of the load to come.
    next: File,
    file: File,
    loaded: bool,
    /// The looks since the viewer got the file.
    turns: u8,
    first: Option<FirstView>,
    /// The `pageZoom` last set here or chosen by the viewer, and the view it was for.
    set: f64,
    at: View,
    /// The `pageZoom` the user chose since.
    users: Option<f64>,
    /// The size at the last look.
    seen: Size,
    asking: Option<u64>,
    questions: u64,
}

impl PdfZoom {
    pub(super) fn new(zoom: f64) -> Self {
        Self {
            zoom,
            next: File::Unreadable,
            file: File::Unreadable,
            loaded: false,
            turns: 0,
            first: None,
            set: 1.0,
            at: View {
                size: (0.0, 0.0),
                points_per_inch: 0.0,
            },
            users: None,
            seen: (0.0, 0.0),
            asking: None,
            questions: 0,
        }
    }

    pub(super) fn will_load(&mut self, file: File) {
        self.next = file;
    }

    /// Another document is in the web view.
    pub(super) fn committed(&mut self) {
        self.file = self.next;
        self.loaded = false;
        self.turns = 0;
        self.first = None;
        self.asking = None;
    }

    pub(super) fn loaded(&mut self) {
        self.loaded = true;
    }

    /// The app's zoom is now `zoom`.
    pub(super) fn zoom(&mut self, zoom: f64) -> Step {
        self.zoom = zoom;
        self.apply()
    }

    /// One turn: the web view has `size` and the scale `page_zoom`.
    pub(super) fn look(&mut self, page_zoom: f64, size: Size) -> Step {
        let rests = std::mem::replace(&mut self.seen, size) == size;
        if !self.loaded || self.asking.is_some() || size.0 <= 0.0 {
            return Step::Nothing;
        }
        self.turns = self.turns.saturating_add(1);
        let known = same(page_zoom, self.set) || self.users.is_some_and(|users| same(page_zoom, users));
        if self.first.is_some() && known && (self.at.size == size || !rests) {
            return Step::Nothing;
        }
        self.questions += 1;
        self.asking = Some(self.questions);
        Step::Ask(self.questions)
    }

    /// The answer to question `number`: the web view was laid out as `page` (`None`: it did not say), and it has the
    /// scale `page_zoom` in `view`.
    pub(super) fn answered(&mut self, number: u64, page: Option<Page>, page_zoom: f64, view: View) -> Step {
        if self.asking != Some(number) {
            return Step::Nothing;
        }
        self.asking = None;
        let near = |a: f64, b: f64| (a - b).abs() < 1.0;
        let Some(Page(size, locked)) = page else {
            return Step::Nothing;
        };
        if locked {
            self.turns = 0;
            return Step::Nothing;
        }
        if !near(size.0, view.size.0) || !near(size.1, view.size.1) {
            return Step::Nothing;
        }
        if self.is_first_view(page_zoom, view) {
            self.first = Some(FirstView { page_zoom, view });
            self.set = page_zoom;
            self.users = None;
            self.at = view;
            return if same(self.zoom, 1.0) {
                Step::Nothing
            } else {
                self.apply()
            };
        }
        if self.first.is_none() {
            return Step::Nothing;
        }
        let resized = self.at.size != view.size;
        if resized {
            self.at = view;
        }
        if !same(page_zoom, self.set) {
            self.users = Some(page_zoom);
            return Step::Nothing;
        }
        if resized { self.apply() } else { Step::Nothing }
    }

    /// Whether the viewer chose `page_zoom` itself.
    fn is_first_view(&self, page_zoom: f64, view: View) -> bool {
        if self.turns > PATIENCE {
            return self.first.is_none();
        }
        // the same number can mean another size after a resize, so it must be set again
        let set_here = self.first.is_some() && same(page_zoom, self.set);
        let computed = self.file.scale(view).map(|scale| scale / view.size.0);
        !set_here && computed.is_some_and(|scale| same(page_zoom, scale))
    }

    fn apply(&mut self) -> Step {
        let Some(first) = self.first else {
            return Step::Nothing;
        };
        let resized = match (self.file.scale(self.at), self.file.scale(first.view)) {
            (Some(now), Some(then)) => now / then,
            _ => 1.0,
        };
        self.set = first.page_zoom * self.zoom * resized;
        self.users = None;
        self.asking = None;
        Step::Set(self.set)
    }
}

/// Whether two scales are one, through the viewer's rounding.
fn same(a: f64, b: f64) -> bool {
    (a - b).abs() <= b.abs() * 0.005
}

#[cfg(test)]
#[path = "pdf_zoom_tests.rs"]
mod tests;
