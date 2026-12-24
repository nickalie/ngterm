//! Markdown files as page sessions and page companions (upstream #1244): the row opens with its link grant, a file that
//! cannot be read opens nothing, the row comes back after a relaunch, and another machine is handed the page with its
//! grant and served the files that the grant admits.

use std::path::Path;
use std::sync::Arc;

use ngterm_proto::command::SessionCmd;
use ngterm_proto::{Args, Command, Request, Response};
use serde_json::{Value, json};
use uuid::Uuid;

use super::content_pages::{ContentHost, Files};
use super::page_restore::{html_overlays, launch};
use super::page_serve::FakeChannel;
use super::{Fixture, answered_id, args, failure, send, short_tempdir, wire};
use crate::html::markdown_page::link_grant;
use crate::html::{HtmlOverlay, HtmlSource};
use crate::remote::page_serve::{MAX_PENDING_LINES, PageChannel, PageServeFrame, encode};

const ROWS: [SessionCmd; 2] = [SessionCmd::Page, SessionCmd::CompanionPage];

fn fixture() -> Fixture {
    let mut fixture = Fixture::new(0);
    fixture.core.set_html_host(Box::new(ContentHost));
    fixture
}

fn open(fixture: &mut Fixture, cmd: SessionCmd, path: &str, navigation: bool) -> Response {
    let target = wire(fixture.sessions[0]);
    fixture.session(
        cmd,
        Some(&target),
        args(|a| {
            a.markdown_file = Some(path.to_owned());
            a.navigation = navigation.then_some(true);
        }),
    )
}

fn shown(fixture: &Fixture, row: Uuid) -> HtmlOverlay {
    fixture.store().session(row).unwrap().overlay.page().unwrap().clone()
}

#[test]
fn a_markdown_file_opens_as_a_page_row_and_follows_links_only_with_navigation() {
    let files = Files::new();
    let path = files.path("README.md");
    let grant = link_grant(&path, "/home/u");
    assert!(grant.is_some());
    for cmd in ROWS {
        for navigation in [true, false] {
            let mut fixture = fixture();
            let parent = fixture.sessions[0];
            let response = open(&mut fixture, cmd, &path, navigation);
            let row = answered_id(&response).unwrap_or_else(|| panic!("{cmd:?}: {response:?}"));

            let page = shown(&fixture, row);
            assert_eq!(page.source, HtmlSource::Markdown { path: path.clone() }, "{cmd:?}");
            assert!(page.row, "{cmd:?}");
            assert_eq!(page.flags.navigation, navigation, "{cmd:?}");
            assert_eq!(page.markdown_links, grant.clone().filter(|_| navigation), "{cmd:?}");
            let expected = (cmd == SessionCmd::CompanionPage).then_some(parent);
            assert_eq!(fixture.store().session(row).unwrap().parent_id(), expected, "{cmd:?}");
        }
    }
}

#[test]
fn a_markdown_file_that_cannot_be_read_opens_no_row() {
    let files = Files::new();
    let missing = files.path("missing.md");
    for cmd in ROWS {
        let mut fixture = fixture();
        let before = fixture.order(fixture.workspace);
        assert_eq!(
            open(&mut fixture, cmd, &missing, false),
            failure(&format!("session.overlay.open: unreadable markdown file: {missing}")),
            "{cmd:?}"
        );
        assert_eq!(fixture.order(fixture.workspace), before, "{cmd:?}");
    }
}

#[test]
fn a_markdown_row_comes_back_with_its_links_after_a_relaunch() {
    let state = short_tempdir();
    let files = Files::new();
    let path = files.path("README.md");
    let (mut core, _, anchor) = launch(state.path());
    core.set_html_host(Box::new(ContentHost));
    let created = send(
        &mut core,
        Command::Session(SessionCmd::Page),
        Some(&wire(anchor)),
        args(|a| (a.markdown_file, a.navigation) = (Some(path.clone()), Some(true))),
    );
    let row = answered_id(&created).unwrap_or_else(|| panic!("{created:?}"));
    assert!(core.save_all());
    drop(core);

    let (mut core, window, _) = launch(state.path());

    let page = core.library().store(window).unwrap().session(row).unwrap();
    let page = page.overlay.page().unwrap();
    assert_eq!(page.markdown_links, link_grant(&path, "/home/u"));
    assert!(page.markdown_links.is_some());
    let node = html_overlays(&mut core, row);
    assert_eq!(
        (&node[0]["markdown"], &node[0]["navigation"]),
        (&json!(path), &json!(true))
    );
}

fn result(response: &Response) -> &Value {
    response.result.as_ref().unwrap_or_else(|| panic!("{response:?}"))
}

#[test]
fn another_machine_is_handed_a_markdown_row_with_its_links_and_served_its_files() {
    let files = Files::new();
    let path = files.path("README.md");
    let guide = files.path("guide.md");
    std::fs::write(&guide, "# Guide\n").unwrap();
    let mut fixture = fixture();
    let row = answered_id(&open(&mut fixture, SessionCmd::CompanionPage, &path, true)).unwrap();

    let attached = fixture.session(SessionCmd::CompanionPageAttach, Some(&wire(row)), Args::default());
    let page = &result(&attached)["companionPage"];
    let grant = link_grant(&path, "/home/u").unwrap();
    assert_eq!(page["source"], json!({"markdown": {"path": path}}));
    assert_eq!(page["markdownLinks"], json!({"path": grant.path, "root": grant.root}));
    assert_eq!(page["navigation"], json!(true));

    let claimed = fixture.core.dispatch(&Request {
        target: page["token"].as_str().map(Into::into),
        ..Request::new(Command::Session(SessionCmd::OverlayPageServe))
    });
    let channel = FakeChannel::new(MAX_PENDING_LINES);
    let shared: Arc<dyn PageChannel> = channel.clone();
    let stream = fixture
        .core
        .adopt_page_serve_stream(result(&claimed)["id"].as_str().unwrap(), shared)
        .expect("the attachment is adopted");
    let outside = Path::new(&grant.root).parent().unwrap().join("outside.md");
    std::fs::write(&outside, "# Outside\n").unwrap();
    let ask = |id, wanted: &str| {
        let mut line = encode(&PageServeFrame::Resource {
            id,
            path: wanted.to_owned(),
        })
        .unwrap();
        line.pop();
        assert!(stream.take(&line).is_none());
        channel.frame()
    };
    for (id, wanted) in [(1, &path), (2, &guide)] {
        let first = ask(id, wanted);
        assert!(
            matches!(first, Some(PageServeFrame::Head { .. })),
            "{wanted}: {first:?}"
        );
        while !matches!(channel.frame(), Some(PageServeFrame::End { .. }) | None) {}
    }
    assert_eq!(
        ask(3, &outside.to_string_lossy()),
        Some(PageServeFrame::Failure {
            id: 3,
            error: "file is outside the page's folder".to_owned(),
        })
    );
}
