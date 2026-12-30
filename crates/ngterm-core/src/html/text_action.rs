//! One action on a text page (`session.overlay.follow|search|wrap|expand|changes|files`) against the page's own value:
//! what it changes at once, what it still asks the page's renderer, and the answer's text. The desktop's commands
//! ([`crate::commands`]) and a mobile app's shown pages answer from the same rules.

use super::text_page::{self, TextChanges, TextFiles};
use super::{HtmlOverlay, HtmlPageKind, HtmlSource, ReplicaContent, SearchCount, SearchStep};
use crate::model::{TextChangesFailure, TextExpandFailure, TextLogFollowFailure, TextSearchFailure, TextWrapFailure};
use crate::remote::remote_text::{SearchRequest, TextPageAction};

/// What an action that ran on the page's value leaves to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TextStep {
    /// It is done, with its answer's text.
    Done(Option<String>),
    /// The renderer steps the search, then [`HtmlOverlay::searched`] answers.
    Search(SearchStep),
    /// The renderer steps to the next or previous change, then [`HtmlOverlay::stepped`] answers.
    Changes { forward: bool },
    /// The renderer goes to the file, then [`HtmlOverlay::went_to`] answers.
    File(String),
}

impl HtmlOverlay {
    /// Runs `action` on this page as far as its value goes.
    ///
    /// # Errors
    ///
    /// The refusal's text: another kind of page, or a step with no query.
    pub fn begin_text_action(&mut self, action: TextPageAction) -> Result<TextStep, String> {
        match action {
            TextPageAction::Follow(mode) => {
                let state = self
                    .log_state
                    .ok_or_else(|| TextLogFollowFailure::NotLog.message().to_owned())?;
                let following = mode.desired_value(state.following);
                self.set_text_log_following(following);
                Ok(TextStep::Done(Some(follow_answer(following))))
            }
            TextPageAction::Wrap(mode) => {
                if self.source.kind() != HtmlPageKind::Text {
                    return Err(TextWrapFailure::NotText.message().to_owned());
                }
                let wrapped = mode.desired_value(self.text_wrap);
                self.set_text_wrap(wrapped);
                Ok(TextStep::Done(Some(wrap_answer(wrapped))))
            }
            TextPageAction::Expand(mode) => {
                self.lays_out_records()
                    .map_err(|failure| failure.message().to_owned())?;
                let expanded = mode.desired_value(self.text_expand);
                self.set_text_expand(expanded);
                Ok(TextStep::Done(Some(expand_answer(expanded))))
            }
            TextPageAction::Search(search) => self
                .begin_search(search)
                .map_err(|failure| failure.message().to_owned()),
            TextPageAction::Changes { forward } => {
                self.steps_changes().map_err(|failure| failure.message())?;
                Ok(TextStep::Changes { forward })
            }
            TextPageAction::Files(target) => {
                self.steps_changes().map_err(|failure| failure.message())?;
                Ok(TextStep::File(target))
            }
        }
    }

    fn begin_search(&mut self, search: SearchRequest) -> Result<TextStep, TextSearchFailure> {
        if self.source.kind() != HtmlPageKind::Text {
            return Err(TextSearchFailure::NotText);
        }
        let forward = match search {
            SearchRequest::Query(query) => {
                self.set_text_search(&query);
                return Ok(TextStep::Done(None));
            }
            SearchRequest::Close => {
                self.set_text_search("");
                return Ok(TextStep::Done(None));
            }
            SearchRequest::Next => true,
            SearchRequest::Previous => false,
        };
        let query = self
            .text_search
            .as_ref()
            .ok_or(TextSearchFailure::NoQuery)?
            .query
            .clone();
        Ok(TextStep::Search(SearchStep {
            forward,
            query,
            revision: self.search_revision,
        }))
    }

    /// Whether the page can lay its records out: a JSON Lines page that is no log page.
    ///
    /// # Errors
    ///
    /// Why it cannot.
    pub fn lays_out_records(&self) -> Result<(), TextExpandFailure> {
        let records = self
            .text_path()
            .is_some_and(|path| text_page::language(path) == Some(text_page::RECORDS_LANGUAGE));
        if !records {
            return Err(TextExpandFailure::NotJsonLines);
        }
        if self.text_log.is_some() {
            return Err(TextExpandFailure::Log);
        }
        Ok(())
    }

    /// Whether the page steps between changes and files: a plain diff page, no log page of a patch.
    ///
    /// # Errors
    ///
    /// Why it does not.
    pub fn steps_changes(&self) -> Result<(), TextChangesFailure> {
        let diff = self.text_log.is_none() && self.text_path().is_some_and(text_page::is_diff);
        if diff { Ok(()) } else { Err(TextChangesFailure::NotDiff) }
    }

    fn text_path(&self) -> Option<&str> {
        match &self.source {
            HtmlSource::Text { path, .. }
            | HtmlSource::Replica {
                path,
                content: ReplicaContent::Text { .. },
            } => Some(path),
            _ => None,
        }
    }

    /// Takes the count the renderer answered `step` with, a move pausing a following log as the page's own does; the
    /// answer's text.
    pub fn searched(&mut self, step: &SearchStep, count: SearchCount) -> String {
        self.set_text_search_report(step.revision, &step.query, count);
        if count.matches > 0 {
            self.set_text_log_following(false);
        }
        search_answer(count)
    }

    /// Takes the changes the renderer answered a step with; the answer's text.
    ///
    /// # Errors
    ///
    /// A page with no change to step to.
    pub fn stepped(&mut self, changes: TextChanges) -> Result<String, String> {
        if changes.count > 0 {
            self.set_text_changes_report(Some(changes));
        }
        changes_answer(changes).map_err(|failure| failure.message())
    }

    /// Takes the file the renderer went to for `target`; the answer's text.
    ///
    /// # Errors
    ///
    /// No such file.
    pub fn went_to(&mut self, target: &str, files: Option<TextFiles>) -> Result<String, String> {
        let files = files.ok_or_else(|| TextChangesFailure::NoFile(target.to_owned()).message())?;
        let answer = files_answer(&files);
        self.set_text_files_report(Some(files));
        Ok(answer)
    }
}

/// The state a follow left, as its answer names it.
#[must_use]
pub fn follow_answer(following: bool) -> String {
    (if following { "following" } else { "paused" }).to_owned()
}

/// The state a wrap left, as its answer names it.
#[must_use]
pub fn wrap_answer(wrapped: bool) -> String {
    (if wrapped { "wrapped" } else { "unwrapped" }).to_owned()
}

/// The state an expand left, as its answer names it.
#[must_use]
pub fn expand_answer(expanded: bool) -> String {
    (if expanded { "expanded" } else { "collapsed" }).to_owned()
}

/// A search step's answer: `N of M` for the match it reached.
#[must_use]
pub fn search_answer(count: SearchCount) -> String {
    format!("{} of {}", count.current, count.matches)
}

/// A change step's answer: `N of M` for the change it reached.
///
/// # Errors
///
/// A page with no changes.
pub fn changes_answer(changes: TextChanges) -> Result<String, TextChangesFailure> {
    if changes.count == 0 {
        return Err(TextChangesFailure::NoChanges);
    }
    Ok(format!("{} of {}", changes.current, changes.count))
}

/// A file jump's answer: `N of M: path` for the file it reached.
#[must_use]
pub fn files_answer(files: &TextFiles) -> String {
    format!("{} of {}: {}", files.current, files.count, files.path)
}

#[cfg(test)]
mod tests {
    use super::super::HtmlPageFlags;
    use super::super::text_page::TextLog;
    use super::*;
    use crate::remote::remote_text::ToggleMode;

    fn page(path: &str) -> HtmlOverlay {
        HtmlOverlay::new(
            HtmlSource::Replica {
                path: path.to_owned(),
                content: ReplicaContent::Text { line: None },
            },
            HtmlPageFlags::default(),
        )
    }

    fn log(path: &str) -> HtmlOverlay {
        page(path).with_text_log(Some(TextLog { tail: 10, follow: true }))
    }

    fn done(text: &str) -> TextStep {
        TextStep::Done(Some(text.to_owned()))
    }

    #[test]
    fn a_search_sets_its_query_steps_it_and_closes_it() {
        let mut page = page("/a.txt");
        let search = |request| TextPageAction::Search(request);
        assert_eq!(
            page.begin_text_action(search(SearchRequest::Next)),
            Err("no search query: set one first".to_owned())
        );
        let query = search(SearchRequest::Query("main".to_owned()));
        assert_eq!(page.begin_text_action(query), Ok(TextStep::Done(None)));
        let Ok(TextStep::Search(step)) = page.begin_text_action(search(SearchRequest::Previous)) else {
            panic!("a step goes to the renderer");
        };
        assert_eq!((step.forward, step.query.as_str()), (false, "main"));
        let count = SearchCount { matches: 4, current: 2 };
        assert_eq!(page.searched(&step, count), "2 of 4");
        assert_eq!(page.text_search.as_ref().map(|search| search.matches), Some(4));
        assert_eq!(
            page.begin_text_action(search(SearchRequest::Close)),
            Ok(TextStep::Done(None))
        );
        assert_eq!(page.text_search, None);
    }

    #[test]
    fn a_match_found_in_a_following_log_pauses_it() {
        let mut page = log("/a.log");
        page.set_text_search("x");
        let step = SearchStep {
            forward: true,
            query: "x".to_owned(),
            revision: page.search_revision,
        };
        page.searched(&step, SearchCount { matches: 0, current: 0 });
        assert!(page.log_state.unwrap().following);
        page.searched(&step, SearchCount { matches: 1, current: 1 });
        assert!(!page.log_state.unwrap().following);
    }

    #[test]
    fn a_toggle_names_the_state_it_left_and_refuses_another_page() {
        let mut text = page("/a.jsonl");
        assert_eq!(
            text.begin_text_action(TextPageAction::Wrap(ToggleMode::Toggle)),
            Ok(done("wrapped"))
        );
        assert_eq!(
            text.begin_text_action(TextPageAction::Wrap(ToggleMode::Off)),
            Ok(done("unwrapped"))
        );
        assert_eq!(
            text.begin_text_action(TextPageAction::Expand(ToggleMode::On)),
            Ok(done("expanded"))
        );
        assert_eq!(
            text.begin_text_action(TextPageAction::Follow(ToggleMode::On)),
            Err("no log page".to_owned())
        );
        let mut followed = log("/a.jsonl");
        assert_eq!(
            followed.begin_text_action(TextPageAction::Follow(ToggleMode::Toggle)),
            Ok(done("paused"))
        );
        assert_eq!(
            followed.begin_text_action(TextPageAction::Expand(ToggleMode::On)),
            Err("log page: expand works on a static page".to_owned())
        );
        assert_eq!(
            page("/a.txt").begin_text_action(TextPageAction::Expand(ToggleMode::On)),
            Err("no JSON Lines page".to_owned())
        );
        let mut pdf = HtmlOverlay::new(
            HtmlSource::Pdf {
                path: "/a.pdf".to_owned(),
            },
            HtmlPageFlags::default(),
        );
        for action in [
            TextPageAction::Wrap(ToggleMode::On),
            TextPageAction::Search(SearchRequest::Close),
        ] {
            assert_eq!(pdf.begin_text_action(action), Err("no text page".to_owned()));
        }
    }

    #[test]
    fn a_diff_page_steps_its_changes_and_files() {
        let mut diff = page("/a.diff");
        assert_eq!(
            diff.begin_text_action(TextPageAction::Changes { forward: true }),
            Ok(TextStep::Changes { forward: true })
        );
        assert_eq!(
            diff.stepped(TextChanges { count: 3, current: 2 }),
            Ok("2 of 3".to_owned())
        );
        assert_eq!(diff.text_changes.map(|changes| changes.current), Some(2));
        assert_eq!(
            diff.stepped(TextChanges { count: 0, current: 0 }),
            Err("no changes".to_owned())
        );
        assert_eq!(
            diff.begin_text_action(TextPageAction::Files("2".to_owned())),
            Ok(TextStep::File("2".to_owned()))
        );
        let reached = TextFiles {
            count: 4,
            current: 2,
            path: "b.go".to_owned(),
        };
        assert_eq!(diff.went_to("2", Some(reached)), Ok("2 of 4: b.go".to_owned()));
        assert_eq!(diff.went_to("9", None), Err("no file 9".to_owned()));
        assert_eq!(
            log("/a.diff").begin_text_action(TextPageAction::Changes { forward: true }),
            Err("no diff page".to_owned())
        );
    }
}
