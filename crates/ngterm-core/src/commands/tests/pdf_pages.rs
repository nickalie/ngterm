//! `session.overlay.open --pdf` and a clicked PDF file (upstream's `ControlDispatcherOverlayTests` PDF cases,
//! `AppStoreTreeProjectionTests.aPdfPageProjectsOnlyItsPdfSource` and `ControlServerLinkOverlayTests`' PDF clicks).

use std::path::Path;

use ngterm_proto::command::SessionCmd;
use ngterm_proto::{Args, Response};
use serde_json::{Value, json};
use uuid::Uuid;

use super::page_restore::{html_overlays, launch, outcome};
use super::{Fixture, args, failure, short_tempdir, wire};
use crate::html::{HtmlNavigation, HtmlSource, errors, pdf_page};

const ONE_SOURCE: &str =
    "session.overlay.open takes one of a command, --html, --url, --image, --markdown, --text or --pdf";
const OPTIONS: &str = "session.overlay.open: --pdf takes no --wait, --cwd, --navigation, --js, --accept-files, --chromeless, --persistent or --browse";

struct Host;

impl crate::html::HtmlHost for Host {
    fn persistent_store_failure(&self) -> Option<String> {
        None
    }
    fn navigate(&self, _: Uuid, _: HtmlNavigation) -> Result<(), String> {
        Ok(())
    }
}

fn fixture() -> Fixture {
    let mut f = Fixture::new(1);
    f.core.set_html_host(Box::new(Host));
    f
}

fn written(dir: &Path, name: &str, bytes: &[u8]) -> String {
    let path = dir.join(name);
    std::fs::write(&path, bytes).unwrap();
    path.to_string_lossy().into_owned()
}

fn open(f: &mut Fixture, id: Uuid, path: &str) -> Response {
    let path = path.to_owned();
    f.session(SessionCmd::OverlayOpen, Some(&wire(id)), args(|a| a.pdf = Some(path)))
}

fn page(f: &mut Fixture, id: Uuid) -> Option<Value> {
    html_overlays(&mut f.core, id).get(0).cloned()
}

/// Upstream's `pdfOpenRejectsInvalidInputsBeforeCallingActions`: every refusal comes before the target resolves.
#[test]
fn a_pdf_open_refuses_its_sources_flags_and_path_before_any_target() {
    let mut f = Fixture::new(0);
    let pdf = crate::html::os_path("/tmp/r.pdf");
    let mut cases = vec![
        (
            json!({"pdf": "docs/r.pdf"}),
            "session.overlay.open: --pdf must be an absolute path",
        ),
        (
            json!({"pdf": crate::html::os_path("/tmp/r.txt")}),
            "session.overlay.open: --pdf must be a .pdf file",
        ),
        (
            json!({"pdf": pdf, "line": 3}),
            "session.overlay.open: --line requires --text",
        ),
    ];
    for other in [
        json!({"command": "cat"}),
        json!({"html": crate::html::os_path("/tmp/r.html")}),
        json!({"url": "https://example.com/"}),
        json!({"image": crate::html::os_path("/tmp/a.png")}),
        json!({"markdownFile": crate::html::os_path("/tmp/a.md")}),
        json!({"textFile": crate::html::os_path("/tmp/a.go")}),
    ] {
        cases.push((merged(&pdf, &other), ONE_SOURCE));
    }
    for option in [
        json!({"wait": true}),
        json!({"cwd": crate::html::os_path("/tmp")}),
        json!({"navigation": true}),
        json!({"javascript": true}),
        json!({"acceptFiles": true}),
        json!({"chromeless": true}),
        json!({"persistent": true}),
        json!({"browse": true}),
    ] {
        cases.push((merged(&pdf, &option), OPTIONS));
    }
    for (value, error) in cases {
        let input: Args = serde_json::from_value(value.clone()).unwrap();
        for command in [SessionCmd::OverlayOpen, SessionCmd::CompanionPage] {
            assert_eq!(
                f.session(command, Some("gone"), input.clone()),
                failure(error),
                "{value}"
            );
        }
    }
    let row = args(|a| a.pdf = Some(pdf));
    for (command, error) in [
        (
            SessionCmd::CompanionPage,
            "a page companion needs --html, --url or --markdown",
        ),
        (SessionCmd::Page, "a page session needs --html, --url or --markdown"),
    ] {
        assert_eq!(f.session(command, Some("gone"), row.clone()), failure(error));
    }
}

fn merged(pdf: &str, other: &Value) -> Value {
    let mut value = other.clone();
    value["pdf"] = json!(pdf);
    value
}

/// Upstream's `aPdfPageProjectsOnlyItsPdfSource`.
#[test]
fn a_pdf_page_reads_back_only_its_pdf_source() {
    let dir = tempfile::tempdir().unwrap();
    let mut f = fixture();
    let id = f.sessions[0];
    let path = written(dir.path(), "R.PDF", b"%PDF-1.7\n");
    let dotted = dir.path().join(".").join("R.PDF").to_string_lossy().into_owned();
    let response = open(&mut f, id, &dotted);
    assert!(response.ok, "{response:?}");
    let node = page(&mut f, id).unwrap();
    assert_eq!(node["pdf"], json!(path));
    for absent in ["file", "cwd", "url", "image", "markdown", "document", "text", "clicked"] {
        assert!(node.get(absent).is_none(), "{absent} in {node}");
    }
    assert_eq!(node["javascript"], json!(false));
    let browser = f.session(
        SessionCmd::OverlayNavigate,
        Some(&wire(id)),
        args(|a| a.to = Some("browser".to_owned())),
    );
    assert_eq!(browser, failure(errors::PDF_IN_OVERLAY));
}

#[test]
fn a_file_no_pdf_viewer_can_show_takes_no_slot() {
    let dir = tempfile::tempdir().unwrap();
    let mut f = fixture();
    let id = f.sessions[0];
    let fake = written(dir.path(), "fake.pdf", b"<p>hi</p>");
    let big = written(dir.path(), "big.pdf", b"%PDF-1.7");
    std::fs::OpenOptions::new()
        .write(true)
        .open(&big)
        .unwrap()
        .set_len(pdf_page::MAX_BYTES as u64 + 1)
        .unwrap();
    let gone = dir.path().join("gone.pdf").to_string_lossy().into_owned();
    for (path, reason) in [
        (&fake, "not a pdf file"),
        (&big, "pdf file too large (over 64 MB)"),
        (&gone, "unreadable pdf file"),
    ] {
        assert_eq!(
            open(&mut f, id, path),
            failure(&format!("session.overlay.open: {reason}: {path}"))
        );
        assert_eq!(page(&mut f, id), None);
    }
}

#[test]
fn a_clicked_pdf_file_opens_at_its_size_and_esc_closes_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut f = fixture();
    let id = f.sessions[0];
    let path = written(dir.path(), "r.pdf", b"%PDF-1.7\n");
    let source = HtmlSource::Pdf { path: path.clone() };
    assert!(f.core.open_document_link(source, id, Some(95), None));
    let node = page(&mut f, id).unwrap();
    assert_eq!((&node["pdf"], &node["clicked"]), (&json!(path), &json!(true)));
    assert_eq!(f.store().session(id).unwrap().overlay.size_percent, Some(95));
    let shown = Uuid::parse_str(node["id"].as_str().unwrap()).unwrap();
    assert!(f.core.close_viewer_on_escape(shown));
    assert_eq!(page(&mut f, id), None);
}

/// ngterm's own: upstream keeps no page across a launch.
#[test]
fn a_pdf_page_open_at_quit_comes_back_while_its_file_is_there() {
    let state = short_tempdir();
    let site = tempfile::tempdir().unwrap();
    let path = written(site.path(), "r.pdf", b"%PDF-1.7\n");
    let (mut core, _, session) = launch(state.path());
    assert!(core.open_document_link(HtmlSource::Pdf { path: path.clone() }, session, Some(95), None));
    assert!(core.save_all());
    drop(core);

    let (mut core, _, session) = launch(state.path());
    let pages = html_overlays(&mut core, session);
    assert_eq!(pages[0]["pdf"], json!(path));
    let id = Uuid::parse_str(pages[0]["id"].as_str().unwrap()).unwrap();
    assert!(outcome(&mut core, id).ok);
    drop(core);

    std::fs::remove_file(&path).unwrap();
    let (mut core, _, session) = launch(state.path());
    assert_eq!(html_overlays(&mut core, session), Value::Null);
}
