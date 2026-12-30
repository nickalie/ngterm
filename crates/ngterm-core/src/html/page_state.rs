//! What a page's web view, its user and control change on it, wherever the page is held: a slot of the model, or a
//! page a mobile app shows. The owner tells its listeners; these only say whether anything moved.

use super::text_page::{self, TextChanges, TextFiles, TextLogReport, TextSearch};
use super::{HtmlLoadState, HtmlOverlay, HtmlPageKind, HtmlReloadTarget, SearchCount};

impl HtmlOverlay {
    /// One reload (upstream's `reloadHtmlOverlay` change): the page is loading again, and a reload of the original
    /// forgets where the user had navigated.
    pub fn reload(&mut self, target: HtmlReloadTarget) {
        self.reload_revision += 1;
        self.reload_target = target;
        self.load_state = HtmlLoadState::Loading;
        self.load_error = None;
        if target == HtmlReloadTarget::Original {
            self.current = None;
        }
    }

    /// Records how the page's load stands; whether it changed.
    pub fn set_load_state(&mut self, state: HtmlLoadState, error: Option<String>) -> bool {
        let changed = self.load_state != state || self.load_error != error;
        self.load_state = state;
        self.load_error = error;
        self.content_shown |= state == HtmlLoadState::Loaded;
        changed
    }

    /// Records whether a log page follows its file; false when it is no log page or already says so.
    pub fn set_text_log_following(&mut self, following: bool) -> bool {
        match self.log_state.as_mut() {
            Some(state) if state.following != following => {
                state.following = following;
                true
            }
            _ => false,
        }
    }

    /// Records what a log page last read of its file.
    pub fn set_text_log_report(&mut self, report: TextLogReport) {
        if let Some(state) = self.log_state.as_mut() {
            state.report = report;
        }
    }

    /// Sets a text page's query, cut to [`text_page::MAX_QUERY`], an empty one closing the search. A change moves the
    /// search revision and clears the report; the new revision, `None` for no change or another kind of page.
    pub fn set_text_search(&mut self, query: &str) -> Option<u64> {
        let query = text_page::cut_query(query);
        let current = self.text_search.as_ref().map_or("", |search| search.query.as_str());
        if !self.is_text() || current == query {
            return None;
        }
        self.search_revision += 1;
        self.text_search = (!query.is_empty()).then(|| TextSearch::new(query));
        Some(self.search_revision)
    }

    /// Records the matches of `query` at `revision`, dropped when either is not the page's, so counts never land under
    /// another query.
    pub fn set_text_search_report(&mut self, revision: u64, query: &str, count: SearchCount) {
        if self.search_revision != revision {
            return;
        }
        if let Some(search) = self.text_search.as_mut().filter(|search| search.query == query) {
            search.matches = count.matches;
            search.current = count.current;
        }
    }

    /// Records a diff page's count and current change, `None` while a fresh read is under way.
    pub fn set_text_changes_report(&mut self, changes: Option<TextChanges>) {
        if self.is_text() {
            self.text_changes = changes;
        }
    }

    /// Records a diff page's file count and the file in view, `None` while a fresh read is under way.
    pub fn set_text_files_report(&mut self, files: Option<TextFiles>) {
        if self.is_text() {
            self.text_files = files;
        }
    }

    /// Records whether a text page wraps its long lines; whether it changed.
    pub fn set_text_wrap(&mut self, wrapped: bool) -> bool {
        let changed = self.is_text() && self.text_wrap != wrapped;
        if changed {
            self.text_wrap = wrapped;
        }
        changed
    }

    /// Records whether a text page lays its records out; whether it changed.
    pub fn set_text_expand(&mut self, expanded: bool) -> bool {
        let changed = self.is_text() && self.text_expand != expanded;
        if changed {
            self.text_expand = expanded;
        }
        changed
    }

    fn is_text(&self) -> bool {
        self.source.kind() == HtmlPageKind::Text
    }
}
