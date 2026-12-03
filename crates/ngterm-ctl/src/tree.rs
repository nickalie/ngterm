//! `ngtermctl tree` (`agtermctlKit/Commands.swift` `Tree`): the workspace and session tree of a window, as
//! `formatTree` in `SocketClient.swift` renders it.

use ngterm_proto::tree::{ControlPresentersNode, ControlSessionNode, ControlTree};
use ngterm_proto::{Command, Request};

use crate::{BasicOptions, ClientOptions, RequestCommand};

/// `ngtermctl tree [--socket <socket>] [--json] [--window <window>]`.
#[derive(Debug, clap::Args)]
#[command(about = "Print the workspace/session tree.")]
pub struct Tree {
    #[command(flatten)]
    options: ClientOptions,
}

impl RequestCommand for Tree {
    fn options(&self) -> &BasicOptions {
        &self.options.basic
    }

    fn make_request(&self) -> Request {
        Request {
            args: self.options.with_window(None),
            ..Request::new(Command::Tree)
        }
    }
}

/// The tree as an indented workspace → session listing (no trailing newline): `*` marks the current workspace and
/// the selected session, each session tagged with its split, realization, overlay and scratch state.
#[must_use]
pub fn format_tree(tree: &ControlTree) -> String {
    let mut lines = Vec::new();
    // the sidebar shows the top-level sessions above every workspace, so the listing does too
    let (root, named): (Vec<_>, Vec<_>) = tree
        .workspaces
        .iter()
        .partition(|workspace| workspace.root == Some(true));
    for workspace in root.into_iter().chain(named) {
        let mark = if workspace.active { "*" } else { " " };
        lines.push(format!("{mark} {}  [{}]", workspace.label(), workspace.id));
        lines.extend(workspace.sessions.iter().map(format_session));
    }
    lines.join("\n")
}

fn format_session(session: &ControlSessionNode) -> String {
    let mark = if session.active { "*" } else { " " };
    // a hidden split still owns a live pane, so it is tagged apart from a session without one
    let mut tags = if session.split {
        " (split)"
    } else if session.has_split == Some(true) {
        " (split hidden)"
    } else {
        ""
    }
    .to_owned();
    if session.realized == Some(false) {
        tags.push_str(" (not realized)");
    }
    if session.overlay {
        // a hidden session-wide overlay still occupies the slot; a hidden pane overlay leaves the tag alone
        let hidden = session
            .hidden_overlays
            .as_ref()
            .is_some_and(|slots| slots.iter().any(|slot| slot == "session"));
        tags.push_str(if hidden { " (overlay hidden)" } else { " (overlay)" });
    }
    if session.scratch {
        tags.push_str(" (scratch)");
    }
    format!(
        "  {mark} {}{tags}  [{}]  {}{}",
        session.name,
        session.id,
        session.cwd,
        session_suffix(session)
    )
}

/// What follows the cwd: the split pane's own cwd, the title, live attribution and the presentation state.
fn session_suffix(session: &ControlSessionNode) -> String {
    let labelled = |label: &str, value: Option<&String>| value.map(|value| format!("  {label}: {value}"));
    // upstream's suffix for a pane on a session host of an earlier login
    let attributed = |label: &str, value: Option<&String>, stale: Option<bool>| {
        let earlier = if stale == Some(true) { " (earlier helper)" } else { "" };
        labelled(label, value).map(|text| text + earlier)
    };
    let split_cwd = session.split_cwd.as_ref().filter(|cwd| **cwd != session.cwd);
    let scratch_cwd = session.scratch_cwd.as_ref().filter(|cwd| **cwd != session.cwd);
    let presentation = session.presentation.as_ref().map(|presentation| {
        let presenter = if presentation.mode == "presenter" {
            ", presenter"
        } else {
            ""
        };
        let error = presentation
            .error
            .as_ref()
            .map(|error| format!(" ({error})"))
            .unwrap_or_default();
        format!("  presentation: {}{presenter}{error}", presentation.state)
    });
    let presenters = session
        .presenters
        .as_ref()
        .map(ControlPresentersNode::viewed_by)
        .filter(|viewers| *viewers > 0)
        .map(|viewers| format!("  viewed by: {viewers}"));
    let follows = (session.follows_companions == Some(true)).then(|| "  follows companions".to_owned());
    [
        labelled("split cwd", split_cwd),
        labelled("scratch cwd", scratch_cwd),
        labelled("title", session.title.as_ref()),
        attributed(
            "live attribution",
            session.live_attribution.as_ref(),
            session.live_host_stale,
        ),
        attributed(
            "split live attribution",
            session.split_live_attribution.as_ref(),
            session.split_live_host_stale,
        ),
        presentation,
        presenters,
        follows,
    ]
    .into_iter()
    .flatten()
    .collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn tree(value: serde_json::Value) -> ControlTree {
        serde_json::from_value(value).unwrap()
    }

    fn session(id: &str, extra: serde_json::Value) -> serde_json::Value {
        let mut node = json!({"id": id, "name": id, "cwd": "/w", "active": false, "split": false, "overlay": false,
                              "scratch": false, "flagged": false});
        if let (Some(node), serde_json::Value::Object(extra)) = (node.as_object_mut(), extra) {
            node.extend(extra);
        }
        node
    }

    #[test]
    fn marks_the_current_workspace_and_selected_session() {
        let rendered = format_tree(&tree(json!({"workspaces": [
            {"id": "W1", "name": "one", "active": true, "sessions": [session("a", json!({"active": true}))]},
            {"id": "W2", "name": "two", "active": false, "sessions": [session("b", json!({}))]},
        ]})));
        assert_eq!(rendered, "* one  [W1]\n  * a  [a]  /w\n  two  [W2]\n    b  [b]  /w");
    }

    #[test]
    fn the_top_level_sessions_lead_the_listing_under_their_label() {
        let rendered = format_tree(&tree(json!({"workspaces": [
            {"id": "W1", "name": "one", "active": false, "sessions": []},
            {"id": "R", "name": "", "active": true, "root": true, "sessions": [session("a", json!({"active": true}))]},
        ]})));
        assert_eq!(rendered, "* Top-Level Sessions  [R]\n  * a  [a]  /w\n  one  [W1]");
    }

    #[test]
    fn tags_each_session_state_in_order() {
        let rendered = format_tree(&tree(
            json!({"workspaces": [{"id": "W", "name": "w", "active": true, "sessions": [
                session("shown", json!({"split": true, "hasSplit": true})),
                session("hidden", json!({"hasSplit": true, "realized": false})),
                session("covered", json!({"overlay": true, "scratch": true})),
            ]}]}),
        ));
        let lines: Vec<&str> = rendered.lines().collect();
        assert_eq!(lines[1], "    shown (split)  [shown]  /w");
        assert_eq!(lines[2], "    hidden (split hidden) (not realized)  [hidden]  /w");
        assert_eq!(lines[3], "    covered (overlay) (scratch)  [covered]  /w");
    }

    /// Upstream's `formatTreeTagsAHiddenSessionOverlay`.
    #[test]
    fn a_hidden_session_overlay_is_tagged_apart() {
        for (hidden, tag) in [
            (None, " (overlay)"),
            (Some(json!(["session"])), " (overlay hidden)"),
            (Some(json!(["left"])), " (overlay)"),
        ] {
            let extra = match hidden {
                Some(hidden) => json!({"active": true, "overlay": true, "hiddenOverlays": hidden}),
                None => json!({"active": true, "overlay": true}),
            };
            let rendered = format_tree(&tree(
                json!({"workspaces": [{"id": "w1", "name": "work", "active": true,
                                                                     "sessions": [session("s1", extra)]}]}),
            ));
            assert_eq!(rendered.lines().nth(1), Some(format!("  * s1{tag}  [s1]  /w").as_str()));
        }
    }

    #[test]
    fn the_suffix_carries_split_cwd_title_attribution_and_presentation() {
        let node = session(
            "s",
            json!({"splitCwd": "/x", "title": "t", "liveAttribution": "app", "splitLiveAttribution": "unknown",
                   "presentation": {"state": "failed", "mode": "presenter", "error": "boom"},
                   "presenters": {"mirrors": 2, "presenter": true}}),
        );
        let rendered = format_tree(&tree(json!({"workspaces": [{"id": "W", "name": "w", "active": false,
                                                                 "sessions": [node]}]})));
        assert_eq!(
            rendered.lines().nth(1),
            Some(
                "    s  [s]  /w  split cwd: /x  title: t  live attribution: app  split live attribution: unknown  \
                 presentation: failed, presenter (boom)  viewed by: 3"
            )
        );
    }

    /// Upstream's `SocketClient` tree line for `followsCompanions` (#1044): shown after the viewer count, omitted when
    /// false or absent.
    #[test]
    fn a_row_following_its_origins_companions_says_so_after_the_viewer_count() {
        for (extra, line) in [
            (
                json!({"presenters": {"mirrors": 1}, "followsCompanions": true}),
                "    s  [s]  /w  viewed by: 1  follows companions",
            ),
            (json!({"followsCompanions": false}), "    s  [s]  /w"),
        ] {
            let node = session("s", extra.clone());
            let rendered = format_tree(&tree(json!({"workspaces": [{"id": "W", "name": "w", "active": false,
                                                                     "sessions": [node]}]})));
            assert_eq!(rendered.lines().nth(1), Some(line), "{extra}");
        }
    }

    /// Upstream's `theViewerCountComesFromViewersOrFromAnOlderAppsMirrorsAndPresenter`.
    #[test]
    fn the_viewer_count_comes_from_viewers_or_from_an_older_apps_mirrors_and_presenter() {
        for (presenters, line) in [
            (
                json!({"mirrors": 1, "presenter": true, "viewers": 3}),
                "    s  [s]  /w  viewed by: 3",
            ),
            (json!({"mirrors": 1, "presenter": true}), "    s  [s]  /w  viewed by: 2"),
            (json!({"mirrors": 2}), "    s  [s]  /w  viewed by: 2"),
        ] {
            let node = session("s", json!({ "presenters": presenters }));
            let rendered = format_tree(&tree(json!({"workspaces": [{"id": "W", "name": "w", "active": false,
                                                                     "sessions": [node]}]})));
            assert_eq!(rendered.lines().nth(1), Some(line), "{presenters}");
        }
    }

    #[test]
    fn an_attribution_on_an_earlier_host_says_so() {
        let node = session(
            "s",
            json!({"liveAttribution": "unknown", "liveHostStale": true, "splitLiveAttribution": "unknown",
                   "splitLiveHostStale": false}),
        );
        let rendered = format_tree(&tree(json!({"workspaces": [{"id": "W", "name": "w", "active": false,
                                                                 "sessions": [node]}]})));
        assert_eq!(
            rendered.lines().nth(1),
            Some("    s  [s]  /w  live attribution: unknown (earlier helper)  split live attribution: unknown")
        );
    }

    #[test]
    fn a_split_cwd_equal_to_the_cwd_and_zero_mirrors_print_nothing() {
        let node = session("s", json!({"splitCwd": "/w", "presenters": {"mirrors": 0}}));
        let rendered = format_tree(&tree(json!({"workspaces": [{"id": "W", "name": "w", "active": false,
                                                                 "sessions": [node]}]})));
        assert_eq!(rendered.lines().nth(1), Some("    s  [s]  /w"));
    }

    #[test]
    fn an_empty_tree_prints_nothing() {
        assert_eq!(format_tree(&ControlTree::default()), "");
    }

    #[test]
    fn only_a_different_scratch_directory_prints() {
        for (cwd, expected) in [("/other", "  scratch cwd: /other"), ("/w", "")] {
            let node = session("s", json!({"scratchCwd": cwd}));
            let rendered = format_tree(&tree(json!({"workspaces": [{"id": "W", "name": "w", "active": false,
                                                                     "sessions": [node]}]})));
            assert_eq!(
                rendered.lines().nth(1),
                Some(format!("    s  [s]  /w{expected}").as_str())
            );
        }
    }
}
