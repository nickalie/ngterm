//! `--accept-files` (upstream #1144): the refusals of the option, the routes that carry it, and the machines that a page
//! that accepts files goes to (upstream's `ControlDispatcherOverlayTests`, `ControlDispatcherCompanionsTests`,
//! `AppStoreRemotePageTests`, `AppStoreReplicaPageTests` and `ServerStreamsPageRowTests` cases).

use ngterm_proto::command::SessionCmd;
use ngterm_proto::{Args, Response};
use serde_json::{Value, json};

use super::content_pages::{Files, content_origin, kinds_without};
use super::remote_page::Origin;
use super::{Fixture, args, failure, wire};
use crate::remote::hub::{PAGE_ACCEPT_KIND, SUPPORTED_KINDS};

const REQUIRES_HTML: &str = "session.overlay.open: --accept-files requires --html";
const REQUIRES_JS: &str = "session.overlay.open: --accept-files requires --js";
const REMOTE: &str =
    "session.overlay.open: the machine showing this session cannot take dropped files on a page (update ngterm there)";
const ATTACH: &str = "this page takes dropped files, which needs a newer ngterm on the machine showing it";

/// Opens the page file `files` holds with scripts, and `accept` for the option.
fn open_page(origin: &mut Origin, files: &Files, accept: bool) -> Response {
    let path = files.path("pr.html");
    origin.overlay(SessionCmd::OverlayOpen, |a| {
        a.html = Some(path);
        a.javascript = Some(true);
        a.accept_files = accept.then_some(true);
    })
}

fn pages(origin: &Origin) -> Vec<Value> {
    origin
        .presenter
        .frames("page.request")
        .iter()
        .map(|frame| frame["page"].clone())
        .collect()
}

#[test]
fn the_option_is_refused_outside_a_file_page_with_scripts_on_every_route() {
    let html = crate::html::os_path("/tmp/r.html");
    let cases = [
        (json!({"command": "cat", "javascript": true}), REQUIRES_HTML),
        (
            json!({"url": "http://localhost:5173/", "javascript": true}),
            REQUIRES_HTML,
        ),
        (json!({}), REQUIRES_HTML),
        (json!({"html": html}), REQUIRES_JS),
        (json!({"html": html, "javascript": false}), REQUIRES_JS),
    ];
    let mut f = Fixture::new(0);
    for cmd in [SessionCmd::OverlayOpen, SessionCmd::CompanionPage, SessionCmd::Page] {
        for (wire, error) in &cases {
            let mut wire = wire.clone();
            wire["acceptFiles"] = json!(true);
            let args: Args = serde_json::from_value(wire.clone()).unwrap();
            assert_eq!(f.session(cmd, Some("missing"), args), failure(error), "{cmd:?} {wire}");
        }
    }
}

#[test]
fn an_accepting_page_is_offered_with_its_option_and_an_ordinary_one_without() {
    let files = Files::new();
    let mut origin = content_origin(&SUPPORTED_KINDS);
    for accept in [true, false] {
        assert!(open_page(&mut origin, &files, accept).ok);
        assert_eq!(origin.node()["htmlOverlays"][0]["acceptFiles"], json!(accept));
        assert!(origin.overlay(SessionCmd::OverlayClose, |_| {}).ok);
    }
    let offered: Vec<Option<Value>> = pages(&origin)
        .iter()
        .map(|page| page.get("acceptFiles").cloned())
        .collect();
    assert_eq!(offered, [Some(json!(true)), None]);
}

/// Upstream's `aPresenterWithoutAcceptingPagesIsNotHandedOneButStillShowsAnOrdinaryPage`, on a desktop and a headless
/// origin.
#[test]
fn a_presenter_without_accepting_pages_is_refused_one_before_a_slot_is_taken() {
    for headless in [false, true] {
        let files = Files::new();
        let mut origin = content_origin(&kinds_without(&[PAGE_ACCEPT_KIND]));
        if headless {
            origin.fixture().core.set_presenter_only();
        }
        assert_eq!(open_page(&mut origin, &files, true), failure(REMOTE));
        assert!(pages(&origin).is_empty(), "nothing was handed over");
        assert!(open_page(&mut origin, &files, false).ok, "no slot was reserved");
        assert_eq!(pages(&origin).len(), 1);
    }
}

/// Upstream's `anAcceptingPageAViewerShowsIsNotOfferedOnToOneWithout`: a page whose viewer left waits for one that
/// lists the kind.
#[test]
fn a_parked_accepting_page_moves_only_to_a_presenter_that_shows_it() {
    let files = Files::new();
    let mut origin = content_origin(&SUPPORTED_KINDS);
    assert!(open_page(&mut origin, &files, true).ok);
    let page = pages(&origin)[0]["page"].clone();
    origin.lose_presenter();
    origin.reattach(&kinds_without(&[PAGE_ACCEPT_KIND]));
    assert!(pages(&origin).is_empty(), "held for a later presenter");
    origin.lose_presenter();
    origin.reattach(&SUPPORTED_KINDS);
    let moved = pages(&origin);
    assert_eq!(moved.len(), 1);
    assert_eq!((&moved[0]["page"], &moved[0]["acceptFiles"]), (&page, &json!(true)));
}

/// Upstream's `anAcceptingPageRowIsHandedOnlyToAViewerThatDeclaresIt`.
#[test]
fn an_accepting_page_row_is_handed_only_to_a_viewer_that_declares_it() {
    let files = Files::new();
    let mut f = Fixture::new(1);
    f.core.set_presenter_only();
    let target = wire(f.sessions[0]);
    let mut row = |accept: bool| {
        let response = f.session(
            SessionCmd::Page,
            Some(&target),
            args(|a| {
                a.html = Some(files.path("pr.html"));
                a.javascript = Some(true);
                a.accept_files = Some(accept);
            }),
        );
        assert!(response.ok, "{response:?}");
        response.result.unwrap()["id"].as_str().unwrap().to_owned()
    };
    let (accepting, plain) = (row(true), row(false));
    let mut attach = |row: &str, declared: Option<bool>| {
        f.session(
            SessionCmd::CompanionPageAttach,
            Some(row),
            args(|a| a.accept_files = declared),
        )
    };
    assert_eq!(attach(&accepting, None), failure(ATTACH));
    let handed = attach(&accepting, Some(true));
    assert_eq!(handed.result.unwrap()["companionPage"]["acceptFiles"], json!(true));
    let handed = attach(&plain, None);
    assert!(handed.result.unwrap()["companionPage"].get("acceptFiles").is_none());
}
