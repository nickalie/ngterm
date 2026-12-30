//! Diff page file jumps (upstream's `HtmlOverlayTests.aFilesReportIsReadBackClearedAndEmitsNothing`,
//! `ControlDispatcherOverlayTests.overlayFiles*` and `ControlServerTextPageTests.testAFileJumpNeedsALoadedDiffPage`):
//! `session.overlay.files` moves a plain local diff page to one of its files through its renderer, and the page's
//! report reads back under `text.files`, never emitted.

use std::cell::RefCell;
use std::rc::Rc;

use ngterm_proto::command::SessionCmd;
use ngterm_proto::{Args, Response};
use serde_json::{Value, json};
use uuid::Uuid;

use super::remote_page::Origin;
use super::{Fixture, args, failure, wire};
use crate::html::text_page::TextFiles;
use crate::html::{FilesAnswer, HtmlHost, HtmlNavigation, HtmlOverlay};
use crate::model::{OverlayPane, TextChangesFailure};
use crate::remote::hub::SUPPORTED_KINDS;

/// How the fake page answers a jump.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Answer {
    /// Its renderer is not up: no channel.
    NotUp,
    /// The channel closes unanswered.
    Gone,
    /// The renderer's answer: the file reached, `None` for no such file.
    Reached(Option<TextFiles>),
}

struct Jumps {
    asked: Vec<(Uuid, String)>,
    answer: Answer,
}

struct Host(Rc<RefCell<Jumps>>);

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
    fn go_text_file(&self, page: Uuid, target: &str) -> Option<FilesAnswer> {
        let mut jumps = self.0.borrow_mut();
        jumps.asked.push((page, target.to_owned()));
        let (sender, answer) = std::sync::mpsc::channel();
        match jumps.answer.clone() {
            Answer::NotUp => return None,
            Answer::Gone => drop(sender),
            Answer::Reached(files) => sender.send(files).unwrap(),
        }
        Some(answer)
    }
}

fn fixture() -> (Fixture, Rc<RefCell<Jumps>>) {
    let mut f = Fixture::new(1);
    let jumps = Rc::new(RefCell::new(Jumps {
        asked: Vec::new(),
        answer: Answer::NotUp,
    }));
    f.core.set_html_host(Box::new(Host(Rc::clone(&jumps))));
    (f, jumps)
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

fn page(f: &Fixture, id: Uuid, pane: Option<OverlayPane>) -> HtmlOverlay {
    f.store().html_overlay(id, pane).unwrap().clone()
}

fn go(f: &mut Fixture, target: &str, edit: impl FnOnce(&mut Args)) -> Response {
    f.session(SessionCmd::OverlayFiles, Some(target), args(edit))
}

fn to(file: &str) -> impl FnOnce(&mut Args) {
    move |a: &mut Args| a.to = Some(file.to_owned())
}

fn files(count: usize, current: usize, path: &str) -> TextFiles {
    TextFiles {
        count,
        current,
        path: path.to_owned(),
    }
}

/// The `text` node of the page in session `id`'s first slot.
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

/// Upstream's `aFilesReportIsReadBackClearedAndEmitsNothing`.
#[test]
fn a_files_report_is_read_back_cleared_and_emits_nothing() {
    let (mut f, _) = fixture();
    let id = f.sessions[0];
    let page_id = open_text(&mut f, id, "a.diff", None);
    f.core.commit();
    assert!(text(&mut f, id).get("files").is_none(), "omitted until reported");
    f.core.set_text_files_report(page_id, Some(files(4, 2, "b.go")));
    assert_eq!(
        text(&mut f, id)["files"],
        json!({"count": 4, "current": 2, "path": "b.go"})
    );
    f.core.set_text_files_report(page_id, None);
    assert_eq!(page(&f, id, None).text_files, None);
    assert!(text(&mut f, id).get("files").is_none());
    assert!(f.core.commit().tree_changed.is_empty());
    assert_eq!(TextChangesFailure::NoFile("x.go".to_owned()).message(), "no file x.go");
}

/// A Markdown page takes no files report.
#[test]
fn only_a_text_page_takes_a_files_report() {
    let (mut f, _) = fixture();
    let id = f.sessions[0];
    assert!(
        f.session(
            SessionCmd::OverlayOpen,
            Some(&wire(id)),
            args(|a| a.markdown_file = Some(path("a.md")))
        )
        .ok
    );
    let markdown = page(&f, id, None).id;
    f.core.set_text_files_report(markdown, Some(files(1, 1, "a")));
    assert_eq!(page(&f, id, None).text_files, None);
}

/// Upstream's `testAFileJumpNeedsALoadedDiffPage`: an empty slot, a plain text page and a page whose renderer is not
/// up or never answers are refused.
#[test]
fn a_file_jump_needs_a_loaded_diff_page() {
    let (mut f, jumps) = fixture();
    let id = f.sessions[0];
    let target = wire(id);
    assert_eq!(go(&mut f, &target, to("1")), failure("no overlay"));
    open_text(&mut f, id, "a.log", None);
    assert_eq!(go(&mut f, &target, to("1")), failure("no diff page"));
    assert!(jumps.borrow().asked.is_empty(), "no refused jump reaches a page");
    assert!(f.store_mut().unwrap().close_overlay(id));

    open_text(&mut f, id, "a.diff", None);
    assert_eq!(go(&mut f, &target, to("1")), failure("page not loaded"));
    jumps.borrow_mut().answer = Answer::Gone;
    assert_eq!(go(&mut f, &target, to("1")), failure("page not loaded"));
}

/// Upstream's `overlayFilesRoutesItsTargetAndPane` and `goFile`: the jump asks the page in the addressed slot, the
/// model takes the file reached before the answer `N of M: path`, and a target the page lacks is no file.
#[test]
fn a_file_jump_answers_the_file_reached_and_the_tree_shows_it() {
    let (mut f, jumps) = fixture();
    let id = f.sessions[0];
    let page_id = open_text(&mut f, id, "a.patch", Some("left"));
    let target = wire(id);
    let on_left = |file: &'static str| {
        move |a: &mut Args| {
            a.to = Some(file.to_owned());
            a.pane = Some("left".to_owned());
        }
    };
    jumps.borrow_mut().answer = Answer::Reached(None);
    assert_eq!(go(&mut f, &target, on_left("x.go")), failure("no file x.go"));
    assert!(
        text(&mut f, id).get("files").is_none(),
        "a refused jump records nothing"
    );
    jumps.borrow_mut().answer = Answer::Reached(Some(files(4, 2, "b.go")));
    assert_eq!(
        go(&mut f, &target, on_left("src/b.go")),
        Response::with_result(json!({"id": target, "text": "2 of 4: b.go"}))
    );
    assert_eq!(
        page(&f, id, Some(OverlayPane::Left)).text_files,
        Some(files(4, 2, "b.go"))
    );
    assert_eq!(
        jumps.borrow().asked,
        [(page_id, "x.go".to_owned()), (page_id, "src/b.go".to_owned())]
    );
}

/// Upstream's `overlayFilesRejectsBadInputBeforeCallingActions`: a missing or empty `to`, then the pane, before the
/// session resolves.
#[test]
fn a_file_jump_refuses_bad_input_before_resolving_a_target() {
    let (mut f, jumps) = fixture();
    let request = "session.overlay.files requires to, a file number or path";
    for (edit, error) in [
        (args(|_| {}), request),
        (args(to("")), request),
        (
            args(|a| {
                a.to = Some("2".to_owned());
                a.pane = Some("middle".to_owned());
            }),
            "session.overlay: --pane must be left or right",
        ),
        (args(to("2")), "no such session: missing"),
    ] {
        assert_eq!(
            f.session(SessionCmd::OverlayFiles, Some("missing"), edit),
            failure(error)
        );
    }
    assert!(jumps.borrow().asked.is_empty());
}

/// Upstream's remote refusal: a slot the placement rule hands to a presenter that takes no file jump is the
/// presenter's.
#[test]
fn a_presented_slot_is_jumped_where_it_is_shown() {
    let mut origin = Origin::build(false, &SUPPORTED_KINDS, false);
    assert_eq!(
        origin.overlay(SessionCmd::OverlayFiles, to("1")),
        failure("remote page: step it on the machine that shows it")
    );
}
