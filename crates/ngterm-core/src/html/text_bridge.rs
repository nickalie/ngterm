//! A text page's traffic with its renderer (upstream's `TextPageBridge.swift`), the same for every web engine: the
//! reports `text.js` posts ([`Message`]) and the calls the app makes into the renderer's world. Each call is a script
//! expression whose arguments are JSON, so a text stays data.

use serde_json::{Value, json};

use super::log_follower::Update;
use super::text_page::{Caret, SearchState, TextChanges, TextFiles};
use super::{HtmlOverlay, SearchCount, SearchStep};

/// The renderer's handler (`window.webkit.messageHandlers.ngtermTextPage`, upstream's `agtermTextPage`), in the
/// renderer's world.
pub const HANDLER: &str = "ngtermTextPage";

/// Reads where a shown page is scrolled, with a diff page's step origin and kept file, so its rebuild reopens there
/// (upstream's `navigation`).
pub const NAVIGATION: &str = "ngtermTextNavigation()";

/// Moves the keyboard into the renderer's own search field.
pub const FOCUS_SEARCH: &str = "ngtermTextFocusSearch()";

/// The renderer's call that gives its search field back the keyboard and the selection a rebuild read (upstream's
/// `agtermTextRestoreSearch`), after a push that replaced the field's text.
#[must_use]
pub fn restore_search_call(selection: Caret) -> String {
    call_of(
        "ngtermTextRestoreSearch",
        &[json!(selection.start), json!(selection.end)],
    )
}

/// A report the renderer posted (upstream's `PageHandler`).
#[derive(Debug, Clone, PartialEq)]
pub enum Message {
    /// A new document can take updates; `load` is the build it came from, which only the wrapper's report names.
    Ready { load: Option<u64> },
    /// The user scrolled a log page: whether it now sits at the bottom, and its offset.
    Following { following: bool, top: Option<f64> },
    /// A query typed into the page's own field, empty for a closed search.
    Search(String),
    /// What the page counted for `query` at `revision`.
    Report {
        revision: u64,
        query: String,
        count: SearchCount,
    },
    /// A diff page's count of changes and the one it is on.
    Changes(TextChanges),
    /// A diff page's count of files and the one in view.
    Files(TextFiles),
    /// A diff page's file list got the keyboard or lost it (`text-file-list.js`).
    FileList(bool),
    /// The page's own toggle wrapped its long lines or unwrapped them.
    Wrap(bool),
    /// A JSON Lines page's own toggle asked for its records laid out or shown as written.
    Expand(bool),
}

impl Message {
    /// The report `body` (a JSON object) carries; `None` for anything else.
    #[must_use]
    pub fn parse(body: &str) -> Option<Self> {
        let body: Value = serde_json::from_str(body).ok()?;
        if body.get("ready").and_then(Value::as_bool) == Some(true) {
            return Some(Self::Ready {
                load: body.get("load").and_then(Value::as_u64),
            });
        }
        if let Some(query) = body.get("search").and_then(Value::as_str) {
            return Some(Self::Search(query.to_owned()));
        }
        if let Some(report) = body.get("report") {
            return Self::report(report);
        }
        if let Some(changes) = body.get("changes") {
            return changes_of(changes).map(Self::Changes);
        }
        if let Some(files) = body.get("files") {
            return files_of(files).map(Self::Files);
        }
        if let Some(open) = body.get("fileList").and_then(Value::as_bool) {
            return Some(Self::FileList(open));
        }
        if let Some(wrap) = body.get("wrap").and_then(Value::as_bool) {
            return Some(Self::Wrap(wrap));
        }
        if let Some(expand) = body.get("expand").and_then(Value::as_bool) {
            return Some(Self::Expand(expand));
        }
        let following = body.get("following")?.as_bool()?;
        Some(Self::Following {
            following,
            top: body.get("top").and_then(Value::as_f64),
        })
    }

    fn report(report: &Value) -> Option<Self> {
        let number = |name: &str| report.get(name).and_then(Value::as_u64);
        let count = |name: &str| number(name).and_then(|value| usize::try_from(value).ok());
        Some(Self::Report {
            revision: number("revision")?,
            query: report.get("query")?.as_str()?.to_owned(),
            count: SearchCount {
                matches: count("matches")?,
                current: count("current")?,
            },
        })
    }
}

/// The renderer's update call (upstream's `agtermTextUpdate`).
#[must_use]
pub fn update_call(update: &Update) -> String {
    let arguments = [
        json!(update.text),
        json!(update.report.clipped),
        json!(update.report.waiting),
        json!(update.report.unreadable),
        json!(update.language),
        json!({
            "dropped": update.shift.dropped,
            "cut": update.shift.cut,
            "replaced": update.shift.replaced,
        }),
    ];
    call_of("ngtermTextUpdate", &arguments)
}

/// The renderer's follow call (upstream's `agtermTextSetFollowing`).
#[must_use]
pub fn following_call(following: bool) -> String {
    format!("ngtermTextSetFollowing({following})")
}

/// The renderer's wrap call (upstream's `agtermTextSetWrap`).
#[must_use]
pub fn wrap_call(wrap: bool) -> String {
    format!("ngtermTextSetWrap({wrap})")
}

/// The renderer's search call (upstream's `agtermTextSearchSet`): the model's query at `revision`, `typed` when the
/// page's own field made that revision.
#[must_use]
pub fn search_call(search: &SearchState, typed: bool) -> String {
    call_of(
        "ngtermTextSearchSet",
        &[json!(search.query), json!(search.revision), json!(typed)],
    )
}

/// The renderer's step call (upstream's `agtermTextSearchStep`), which answers the count.
#[must_use]
pub fn step_call(step: &SearchStep) -> String {
    call_of(
        "ngtermTextSearchStep",
        &[json!(step.forward), json!(step.query), json!(step.revision)],
    )
}

/// The count a step's answer carries: `{matches, current}`.
#[must_use]
pub fn step_count(answer: &str) -> Option<SearchCount> {
    let value: Value = serde_json::from_str(answer).ok()?;
    let count = |name: &str| {
        value
            .get(name)
            .and_then(Value::as_u64)
            .and_then(|value| usize::try_from(value).ok())
    };
    Some(SearchCount {
        matches: count("matches")?,
        current: count("current")?,
    })
}

/// The renderer's change step (upstream's `agtermTextChangeStep`), which answers the count and the change it reached.
#[must_use]
pub fn change_step_call(forward: bool) -> String {
    call_of("ngtermTextChangeStep", &[json!(forward)])
}

/// A diff page's `{count, current}`.
#[must_use]
pub fn changes_of(value: &Value) -> Option<TextChanges> {
    let number = |name: &str| {
        value
            .get(name)
            .and_then(Value::as_u64)
            .and_then(|value| usize::try_from(value).ok())
    };
    Some(TextChanges {
        count: number("count")?,
        current: number("current")?,
    })
}

/// The renderer's file jump (upstream's `agtermTextFileGo`), which answers the file it reached.
#[must_use]
pub fn file_go_call(target: &str) -> String {
    call_of("ngtermTextFileGo", &[json!(target)])
}

/// A diff page's `{count, current, path}`; `None` for a page with no files, which reports none (upstream's `files`).
#[must_use]
pub fn files_of(value: &Value) -> Option<TextFiles> {
    let number = |name: &str| {
        value
            .get(name)
            .and_then(Value::as_u64)
            .and_then(|value| usize::try_from(value).ok())
    };
    Some(TextFiles {
        count: number("count").filter(|count| *count > 0)?,
        current: number("current")?,
        path: value.get("path")?.as_str()?.to_owned(),
    })
}

/// Where a shown page was before its rebuild (upstream's `navigation`): its scroll offset, whether a picked change is
/// still the step's origin there, the file a pick or step keeps shown, from 1 and 0 for none, the file line under its
/// bar, from 0, and the search field's selection while it has the keyboard.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Place {
    pub top: f64,
    pub entered: bool,
    pub file: usize,
    pub line: usize,
    pub search: Option<Caret>,
}

impl Place {
    /// The place `ngtermTextNavigation` answered; `None` without a scroll offset.
    #[must_use]
    pub fn of(answer: &str) -> Option<Self> {
        let value: Value = serde_json::from_str(answer).ok()?;
        let count = |name: &str| {
            value
                .get(name)
                .and_then(Value::as_u64)
                .and_then(|count| usize::try_from(count).ok())
                .unwrap_or(0)
        };
        let focused = value.get("focused").and_then(Value::as_bool) == Some(true);
        let search = match (
            value.get("start").and_then(Value::as_u64),
            value.get("end").and_then(Value::as_u64),
        ) {
            (Some(start), Some(end)) if focused => Some(Caret { start, end }),
            _ => None,
        };
        Some(Self {
            top: value.get("top")?.as_f64()?,
            entered: value.get("entered").and_then(Value::as_bool).unwrap_or(false),
            file: count("file"),
            line: count("line"),
            search,
        })
    }
}

/// `function(arguments…)`, each argument as JSON, so a text stays data.
#[must_use]
pub fn call_of(function: &str, arguments: &[Value]) -> String {
    let arguments: Vec<String> = arguments.iter().map(Value::to_string).collect();
    format!("{function}({})", arguments.join(","))
}

/// The search a page's documents start with: the model's query and revision, and the match it showed last.
#[must_use]
pub fn search_state(overlay: &HtmlOverlay) -> SearchState {
    SearchState {
        query: overlay
            .text_search
            .as_ref()
            .map(|search| search.query.clone())
            .unwrap_or_default(),
        revision: overlay.search_revision,
        current: overlay.text_search.as_ref().map_or(0, |search| search.current),
    }
}

#[cfg(test)]
mod tests {
    use super::super::log_follower::Shift;
    use super::super::text_page::TextLogReport;
    use super::*;

    /// Upstream's `PageHandler`: a ready report (the build it names optional), a scroll report (its offset optional), a
    /// typed query, a count, a diff page's changes, the page's own wrap, nothing else.
    #[test]
    fn the_renderer_reports_parse() {
        assert_eq!(Message::parse(r#"{"ready":true}"#), Some(Message::Ready { load: None }));
        assert_eq!(
            Message::parse(r#"{"ready":true,"load":3}"#),
            Some(Message::Ready { load: Some(3) })
        );
        assert_eq!(
            Message::parse(r#"{"following":false,"top":120.5}"#),
            Some(Message::Following {
                following: false,
                top: Some(120.5)
            })
        );
        assert_eq!(
            Message::parse(r#"{"following":true}"#),
            Some(Message::Following {
                following: true,
                top: None
            })
        );
        assert_eq!(Message::parse(r#"{"search":""}"#), Some(Message::Search(String::new())));
        assert_eq!(
            Message::parse(r#"{"report":{"revision":4,"query":"a","matches":3,"current":2}}"#),
            Some(Message::Report {
                revision: 4,
                query: "a".to_owned(),
                count: SearchCount { matches: 3, current: 2 },
            })
        );
        assert_eq!(
            Message::parse(r#"{"changes":{"count":2,"current":1}}"#),
            Some(Message::Changes(TextChanges { count: 2, current: 1 }))
        );
        assert_eq!(Message::parse(r#"{"wrap":true}"#), Some(Message::Wrap(true)));
        assert_eq!(Message::parse(r#"{"expand":true}"#), Some(Message::Expand(true)));
        assert_eq!(Message::parse(r#"{"expand":false}"#), Some(Message::Expand(false)));
        assert_eq!(Message::parse(r#"{"wrap":false}"#), Some(Message::Wrap(false)));
        for other in [
            r#"{"wrap":1}"#,
            r#"{"ready":false}"#,
            r#"{"search":1}"#,
            r#"{"changes":{"count":2}}"#,
            r#"{"report":{"revision":4,"matches":3,"current":2}}"#,
            "[]",
            "not json",
            r#"{"following":1}"#,
        ] {
            assert_eq!(Message::parse(other), None, "{other}");
        }
    }

    /// The calls carry their arguments as JSON, so the text stays data.
    #[test]
    fn the_calls_carry_their_arguments_as_json() {
        let update = Update {
            text: "a\"b\n</script>".to_owned(),
            report: TextLogReport {
                lines: 1,
                clipped: true,
                waiting: false,
                unreadable: true,
            },
            language: None,
            shift: Shift {
                dropped: 2,
                cut: true,
                replaced: false,
            },
        };
        assert_eq!(
            update_call(&update),
            r#"ngtermTextUpdate("a\"b\n</script>",true,false,true,null,{"dropped":2,"cut":true,"replaced":false})"#
        );
        assert_eq!(following_call(false), "ngtermTextSetFollowing(false)");
        let search = SearchState {
            query: "a\"</script>".to_owned(),
            revision: 3,
            current: 1,
        };
        assert_eq!(
            search_call(&search, true),
            r#"ngtermTextSearchSet("a\"</script>",3,true)"#
        );
        let step = SearchStep {
            forward: false,
            query: "b".to_owned(),
            revision: 2,
        };
        assert_eq!(step_call(&step), r#"ngtermTextSearchStep(false,"b",2)"#);
        assert_eq!(change_step_call(true), "ngtermTextChangeStep(true)");
        assert_eq!(wrap_call(true), "ngtermTextSetWrap(true)");
        assert_eq!(
            restore_search_call(Caret { start: 2, end: 7 }),
            "ngtermTextRestoreSearch(2,7)"
        );
    }

    /// A step answers the renderer's `{matches, current}`; anything else is no count.
    #[test]
    fn a_step_answer_carries_its_count() {
        assert_eq!(
            step_count(r#"{"matches":3,"current":1}"#),
            Some(SearchCount { matches: 3, current: 1 })
        );
        for other in ["null", r#"{"matches":3}"#, r#"{"matches":-1,"current":0}"#, "nope"] {
            assert_eq!(step_count(other), None, "{other}");
        }
    }

    /// Upstream's `navigation`: the place a rebuild reopens at, which needs a scroll offset; the search field's
    /// selection counts only while the field has the keyboard (#1028).
    #[test]
    fn a_place_needs_its_scroll_offset() {
        assert_eq!(
            Place::of(r#"{"top":40.5,"entered":true,"file":2,"line":7,"focused":true,"start":1,"end":3}"#),
            Some(Place {
                top: 40.5,
                entered: true,
                file: 2,
                line: 7,
                search: Some(Caret { start: 1, end: 3 }),
            })
        );
        assert_eq!(
            Place::of(r#"{"top":1,"focused":false,"start":1,"end":3}"#).map(|place| place.search),
            Some(None)
        );
        assert_eq!(
            Place::of(r#"{"top":1,"focused":true,"start":1}"#).map(|place| place.search),
            Some(None)
        );
        assert_eq!(
            Place::of(r#"{"top":3}"#),
            Some(Place {
                top: 3.0,
                ..Place::default()
            })
        );
        for answer in ["120", r#"{"entered":true}"#, "null"] {
            assert_eq!(Place::of(answer), None, "{answer}");
        }
    }
}
