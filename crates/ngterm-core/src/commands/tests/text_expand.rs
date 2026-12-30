//! JSON Lines page expand (upstream's `HtmlOverlayTests` expand cases, `ControlDispatcherOverlayTests.overlayExpand*`
//! and `ControlServerTextPageTests` expand cases, #1028): `session.overlay.expand` sets a static JSON Lines page's
//! expand in the model, the page's own toggle lands through the core, and the tree reads it back only while expanded.

use ngterm_proto::command::SessionCmd;
use ngterm_proto::{Args, Response};
use serde_json::{Value, json};
use uuid::Uuid;

use super::remote_page::Origin;
use super::{Fixture, args, failure, wire};
use crate::html::text_page::{TextLog, TextLogState};
use crate::html::{HtmlHost, HtmlNavigation, HtmlOverlay, HtmlPageFlags, HtmlSource, ReplicaContent};
use crate::model::{OverlayPane, OverlayProgram, TextExpandFailure};
use crate::remote::hub::SUPPORTED_KINDS;

/// Web views that take every page; an expand never asks them anything.
struct Host;

impl HtmlHost for Host {
    fn persistent_store_failure(&self) -> Option<String> {
        None
    }
    fn navigate(&self, _: Uuid, _: HtmlNavigation) -> Result<(), String> {
        Ok(())
    }
    fn check_text(&self, _: &str) -> Result<(), String> {
        Ok(())
    }
    fn check_markdown(&self, _: &str) -> Result<(), String> {
        Ok(())
    }
}

fn fixture() -> Fixture {
    let mut f = Fixture::new(1);
    f.core.set_html_host(Box::new(Host));
    f
}

fn path(name: &str) -> String {
    crate::html::os_path(&format!("/tmp/{name}"))
}

/// Opens `name` as a text page in session `id`'s slot `pane`; its page id.
fn open_text(f: &mut Fixture, id: Uuid, name: &str, pane: Option<&str>) -> Uuid {
    let opened = f.session(
        SessionCmd::OverlayOpen,
        Some(&wire(id)),
        args(|a| {
            a.text_file = Some(path(name));
            a.pane = pane.map(str::to_owned);
        }),
    );
    assert!(opened.ok, "{opened:?}");
    page(f, id, pane.map(|_| OverlayPane::Left)).id
}

/// Opens `overlay` in session `id`'s session-wide slot.
fn open(f: &mut Fixture, id: Uuid, overlay: HtmlOverlay) {
    f.store_mut()
        .unwrap()
        .open_html_overlay(id, None, overlay, None, None)
        .unwrap();
}

fn page(f: &Fixture, id: Uuid, pane: Option<OverlayPane>) -> HtmlOverlay {
    f.store().html_overlay(id, pane).unwrap().clone()
}

fn expand(f: &mut Fixture, target: &str, edit: impl FnOnce(&mut Args)) -> Response {
    f.session(SessionCmd::OverlayExpand, Some(target), args(edit))
}

fn mode(mode: &str) -> impl FnOnce(&mut Args) {
    move |a: &mut Args| a.mode = Some(mode.to_owned())
}

fn answer(id: Uuid, state: &str) -> Response {
    Response::with_result(json!({"id": wire(id), "text": state}))
}

fn replica(name: &str) -> HtmlOverlay {
    HtmlOverlay {
        replica_of: Some(Uuid::new_v4()),
        ..HtmlOverlay::new(
            HtmlSource::Replica {
                path: format!("/tmp/{name}"),
                content: ReplicaContent::Text { line: None },
            },
            HtmlPageFlags::default(),
        )
    }
}

/// The `text` node of session `id`'s session-wide page.
fn text(f: &mut Fixture, id: Uuid) -> Value {
    let tree = serde_json::to_value(f.core.tree(None).unwrap()).unwrap();
    let session = tree["workspaces"][0]["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|node| node["id"] == wire(id))
        .unwrap()
        .clone();
    session["htmlOverlays"][0]["text"].clone()
}

/// Upstream's `expandModeSetsTheJSONLinesPage`: each mode leaves the state it names, from either state, emitting once.
#[test]
fn each_mode_sets_the_json_lines_page_and_emits_once() {
    for (raw, from, to) in [
        ("on", false, true),
        ("off", true, false),
        ("toggle", true, false),
        ("toggle", false, true),
    ] {
        let mut f = fixture();
        let id = f.sessions[0];
        let page_id = open_text(&mut f, id, "a.jsonl", None);
        f.core.library_mut().set_text_expand(page_id, from);
        f.core.commit();

        let state = if to { "expanded" } else { "collapsed" };
        assert_eq!(
            expand(&mut f, &wire(id), mode(raw)),
            answer(id, state),
            "{raw} from {from}"
        );

        assert_eq!(page(&f, id, None).text_expand, to, "{raw} from {from}");
        assert_eq!(f.core.commit().tree_changed.len(), 1, "{raw} from {from}");
    }
}

/// Upstream's `overlayExpandDefaultsToToggle` and `anExpandThatChangesNothingEmitsNothing`: an absent mode toggles, and
/// an expand that leaves the state as it was emits nothing.
#[test]
fn an_absent_mode_toggles_and_no_change_emits_nothing() {
    let mut f = fixture();
    let id = f.sessions[0];
    let page_id = open_text(&mut f, id, "a.ndjson", None);
    f.core.commit();
    assert_eq!(expand(&mut f, &wire(id), |_| {}), answer(id, "expanded"));
    assert_eq!(f.core.commit().tree_changed.len(), 1);

    assert!(!f.core.library_mut().set_text_expand(page_id, true));
    assert_eq!(expand(&mut f, &wire(id), mode("on")), answer(id, "expanded"));

    assert!(page(&f, id, None).text_expand);
    assert!(f.core.commit().tree_changed.is_empty());
}

/// Upstream's `overlayExpandRoutesItsModeAndPane`: `--pane` addresses that pane's page and leaves the session's alone.
#[test]
fn a_pane_expand_reaches_that_panes_page() {
    let mut f = fixture();
    let id = f.sessions[0];
    open_text(&mut f, id, "a.jsonl", Some("left"));
    let on_left = |a: &mut Args| {
        a.mode = Some("on".to_owned());
        a.pane = Some("left".to_owned());
    };
    assert_eq!(expand(&mut f, &wire(id), on_left), answer(id, "expanded"));
    assert!(page(&f, id, Some(OverlayPane::Left)).text_expand);
    assert_eq!(expand(&mut f, &wire(id), mode("on")), failure("no overlay"));
}

/// Upstream's `expandRefusesEverythingButAStaticJSONLinesPage`: an empty slot, a Markdown page, a JSON page, a plain
/// text replica and a program are refused.
#[test]
fn an_expand_addresses_only_a_json_lines_page() {
    let mut f = fixture();
    let id = f.sessions[0];
    let target = wire(id);
    assert_eq!(expand(&mut f, &target, mode("on")), failure("no overlay"));
    assert!(
        !expand(&mut f, &wire(Uuid::new_v4()), mode("on")).ok,
        "an unknown session"
    );

    let markdown = |f: &mut Fixture| {
        assert!(
            f.session(
                SessionCmd::OverlayOpen,
                Some(&target),
                args(|a| a.markdown_file = Some(path("a.md")))
            )
            .ok
        );
    };
    markdown(&mut f);
    assert_eq!(expand(&mut f, &target, mode("on")), failure("no JSON Lines page"));
    let markdown_id = page(&f, id, None).id;
    assert!(!f.core.library_mut().set_text_expand(markdown_id, true));
    assert!(f.store_mut().unwrap().close_overlay(id));

    open_text(&mut f, id, "a.json", None);
    assert_eq!(expand(&mut f, &target, mode("on")), failure("no JSON Lines page"));
    assert!(!page(&f, id, None).text_expand);
    assert!(f.store_mut().unwrap().close_overlay(id));

    open(&mut f, id, replica("a.txt"));
    assert_eq!(expand(&mut f, &target, mode("on")), failure("no JSON Lines page"));
    assert!(f.store_mut().unwrap().close_overlay(id));

    assert!(f.store_mut().unwrap().open_overlay(
        id,
        OverlayProgram {
            command: "less".to_owned(),
            ..OverlayProgram::default()
        }
    ));
    assert_eq!(
        expand(&mut f, &target, mode("on")),
        failure("the overlay is not an html page")
    );
    assert_eq!(TextExpandFailure::NotJsonLines.message(), "no JSON Lines page");
    assert_eq!(
        TextExpandFailure::Remote.message(),
        "remote page: expand it on the machine that shows it"
    );
}

/// Upstream's `expandRefusesEverythingButAStaticJSONLinesPage`, its log and replica half: a JSON Lines log page is
/// refused, and a JSON Lines page shown here for another machine expands as a local one, from control and its toggle.
#[test]
fn a_json_lines_log_page_is_refused_and_a_replica_expands() {
    let mut f = fixture();
    let id = f.sessions[0];
    let target = wire(id);
    let log = TextLog { tail: 50, follow: true };
    open(
        &mut f,
        id,
        HtmlOverlay {
            text_log: Some(log),
            log_state: Some(TextLogState::new(log)),
            ..HtmlOverlay::new(
                HtmlSource::Text {
                    path: path("events.jsonl"),
                    line: None,
                },
                HtmlPageFlags::default(),
            )
        },
    );
    assert_eq!(
        expand(&mut f, &target, mode("on")),
        failure("log page: expand works on a static page")
    );
    assert!(f.store_mut().unwrap().close_overlay(id));

    let jsonl = replica("a.jsonl");
    let replica_id = jsonl.id;
    open(&mut f, id, jsonl);
    assert_eq!(expand(&mut f, &target, mode("on")), answer(id, "expanded"));
    assert!(!f.core.set_text_expand_from_page(replica_id, true));
    assert!(f.core.set_text_expand_from_page(replica_id, false));
    assert!(!page(&f, id, None).text_expand);
    assert_eq!(
        TextExpandFailure::Log.message(),
        "log page: expand works on a static page"
    );
}

/// Upstream's `overlayExpandRejectsBadInputBeforeCallingActions`: the mode, then the pane, before the session resolves.
#[test]
fn an_expand_refuses_bad_input_before_resolving_a_target() {
    let mut f = fixture();
    for (edit, error) in [
        (args(mode("maybe")), "invalid overlay expand mode: maybe"),
        (
            args(|a| {
                a.mode = Some("on".to_owned());
                a.pane = Some("middle".to_owned());
            }),
            "session.overlay: --pane must be left or right",
        ),
        (args(mode("on")), "no such session: missing"),
    ] {
        assert_eq!(
            f.session(SessionCmd::OverlayExpand, Some("missing"), edit),
            failure(error)
        );
    }
}

/// Upstream's `aTextPageNodeReportsExpandOnlyWhileExpanded`, with the page's own toggle (upstream's
/// `TextPageBridge.expanded`) writing the same model.
#[test]
fn the_pages_own_toggle_writes_the_model_and_the_tree_reads_it_only_while_expanded() {
    let mut f = fixture();
    let id = f.sessions[0];
    let page_id = open_text(&mut f, id, "a.jsonl", None);
    f.core.commit();
    assert_eq!(text(&mut f, id)["language"], json!("jsonl"));
    assert!(text(&mut f, id).get("expand").is_none());

    assert!(f.core.set_text_expand_from_page(page_id, true));
    assert!(!f.core.set_text_expand_from_page(page_id, true));
    assert_eq!(f.core.commit().tree_changed.len(), 1);
    assert_eq!(text(&mut f, id)["expand"], json!(true));

    assert!(f.core.set_text_expand_from_page(page_id, false));
    assert!(text(&mut f, id).get("expand").is_none());
}

/// A slot the placement rule hands to the presenter is the presenter's to expand.
#[test]
fn a_presented_slot_is_expanded_where_it_is_shown() {
    let mut origin = Origin::build(false, &SUPPORTED_KINDS, false);
    assert_eq!(
        origin.overlay(SessionCmd::OverlayExpand, mode("on")),
        failure("remote page: expand it on the machine that shows it")
    );
}
